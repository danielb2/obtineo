use crate::model::{
    default_obtineo_app, default_version_flag, system_profile_name, AppProfile, Catalog, TrackedApp,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_DIR_VARIABLE: &str = "OBTINEO_CONFIG_DIR";
pub const DATA_DIR_VARIABLE: &str = "OBTINEO_DATA_DIR";

#[cfg(test)]
pub(crate) static STORAGE_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
fn test_storage_dir() -> &'static Path {
    use std::sync::OnceLock;
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "obtineo-test-storage-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).expect("create isolated test storage");
        directory
    })
}

pub fn config_dir() -> PathBuf {
    if let Some(value) = std::env::var_os(CONFIG_DIR_VARIABLE) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    #[cfg(test)]
    if std::env::var_os(DATA_DIR_VARIABLE).is_none_or(|value| value.is_empty()) {
        return test_storage_dir().join("config");
    }
    // Preserve the old test/development override for both locations.
    if let Some(value) = std::env::var_os(DATA_DIR_VARIABLE) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    default_config_dir()
}

pub fn data_dir() -> PathBuf {
    if let Some(value) = std::env::var_os(DATA_DIR_VARIABLE) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    #[cfg(test)]
    return test_storage_dir().join("data");
    #[cfg(not(test))]
    return default_data_dir();
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn catalog_path() -> PathBuf {
    data_dir().join("metadata.toml")
}

fn legacy_catalog_path() -> PathBuf {
    config_dir().join("catalog.json")
}

#[derive(Default, Serialize, Deserialize)]
struct ConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    left_panel_percent: Option<u16>,
    // Top-level apps are legacy input only; profiles are the persisted app lists.
    #[serde(default, skip_serializing)]
    apps: Vec<AppConfig>,
    #[serde(default)]
    profiles: Vec<ProfileConfig>,
}

#[derive(Default, Serialize, Deserialize)]
struct ProfileConfig {
    name: String,
    #[serde(default)]
    apps: Vec<AppConfig>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppConfig {
    id: String,
    name: String,
    url: String,
    #[serde(default)]
    executable: Option<String>,
    #[serde(default = "default_version_flag")]
    version_flag: String,
    #[serde(default, skip_serializing)]
    installed_version: Option<String>,
    #[serde(default, skip_serializing)]
    disabled: bool,
    #[serde(default)]
    preferred_installation_method: Option<String>,
    #[serde(default)]
    package_name: Option<String>,
}

impl AppConfig {
    fn from_app(app: &TrackedApp) -> Self {
        Self {
            id: app.id.clone(),
            name: app.name.clone(),
            url: app.url.clone(),
            executable: app.executable.clone(),
            version_flag: app.version_flag.clone(),
            installed_version: None,
            disabled: false,
            preferred_installation_method: app.preferred_installation_method.clone(),
            package_name: app.package_name.clone(),
        }
    }

    fn blank_app(&self) -> TrackedApp {
        let mut app = TrackedApp::new(self.name.clone(), self.url.clone(), None);
        app.id = self.id.clone();
        app.executable = self.executable.clone();
        app.version_flag = self.version_flag.clone();
        app
    }

    fn apply_to(&self, app: &mut TrackedApp) {
        app.id = self.id.clone();
        app.name = self.name.clone();
        app.url = self.url.clone();
        app.executable = self.executable.clone();
        app.version_flag = self.version_flag.clone();
        app.installed_version = self.installed_version.clone();
        app.disabled = self.disabled;
        app.preferred_installation_method = self.preferred_installation_method.clone();
        app.package_name = self.package_name.clone();
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AppData {
    #[serde(default)]
    active_profile: Option<String>,
    #[serde(default)]
    apps: Vec<TrackedApp>,
}

fn config_from_catalog(catalog: &Catalog) -> ConfigFile {
    let mut profiles = catalog.profiles.clone();
    if profiles.is_empty() {
        let name = if catalog.active_profile.is_empty() {
            system_profile_name()
        } else {
            catalog.active_profile.clone()
        };
        profiles.push(AppProfile {
            name,
            apps: catalog.apps.clone(),
        });
    }
    if let Some(active) = profiles
        .iter_mut()
        .find(|profile| profile.name == catalog.active_profile)
    {
        active.apps = catalog.apps.clone();
    }
    ConfigFile {
        github_token: catalog.github_token.clone(),
        left_panel_percent: catalog.left_panel_percent,
        apps: Vec::new(),
        profiles: profiles
            .into_iter()
            .map(|profile| ProfileConfig {
                name: profile.name,
                apps: profile.apps.iter().map(AppConfig::from_app).collect(),
            })
            .collect(),
    }
}

fn app_data_from_catalog(catalog: &Catalog) -> AppData {
    let mut profiles = catalog.profiles.clone();
    if let Some(active) = profiles
        .iter_mut()
        .find(|profile| profile.name == catalog.active_profile)
    {
        active.apps = catalog.apps.clone();
    }
    let mut apps = Vec::new();
    for profile in &profiles {
        apps.extend(profile.apps.iter().cloned());
    }
    if profiles.is_empty() {
        apps.extend(catalog.apps.iter().cloned());
    }
    AppData {
        active_profile: Some(catalog.active_profile.clone()),
        apps,
    }
}

fn merge_storage(config: ConfigFile, data: AppData) -> Catalog {
    let ConfigFile {
        github_token,
        left_panel_percent,
        apps: shared_apps,
        profiles: config_profiles,
    } = config;
    let AppData {
        active_profile,
        apps: metadata_apps,
    } = data;
    let mut profiles = config_profiles;
    if profiles.is_empty() {
        profiles.push(ProfileConfig {
            name: system_profile_name(),
            apps: shared_apps.clone(),
        });
    } else if profiles.len() == 1 && profiles[0].name == "Default" {
        profiles[0].name = system_profile_name();
    }
    let profiles: Vec<AppProfile> = profiles
        .into_iter()
        .map(|profile| AppProfile {
            name: profile.name,
            apps: profile
                .apps
                .iter()
                .map(|config_app| {
                    let mut app = metadata_apps
                        .iter()
                        .find(|app| app.id == config_app.id)
                        .cloned()
                        .unwrap_or_else(|| config_app.blank_app());
                    let metadata_app = app.clone();
                    config_app.apply_to(&mut app);
                    if metadata_app.installed_version.is_some() {
                        app.installed_version = metadata_app.installed_version;
                    }
                    if app.preferred_installation_method.is_none() {
                        app.preferred_installation_method =
                            metadata_app.preferred_installation_method;
                    }
                    if app.package_name.is_none() {
                        app.package_name = metadata_app.package_name;
                    }
                    app.disabled = metadata_app.disabled;
                    app
                })
                .collect(),
        })
        .collect();
    let active_profile = active_profile
        .filter(|name| profiles.iter().any(|profile| &profile.name == name))
        .unwrap_or_else(|| profiles[0].name.clone());
    let apps = profiles
        .iter()
        .find(|profile| profile.name == active_profile)
        .map(|profile| profile.apps.clone())
        .unwrap_or_default();
    let mut merged_apps: Vec<TrackedApp> = profiles
        .iter()
        .flat_map(|profile| profile.apps.iter().cloned())
        .collect();
    for app in metadata_apps {
        if !merged_apps.iter().any(|existing| existing.id == app.id) {
            merged_apps.push(app);
        }
    }
    let profiles = profiles
        .into_iter()
        .map(|mut profile| {
            profile.apps = profile
                .apps
                .into_iter()
                .map(|app| {
                    merged_apps
                        .iter()
                        .find(|stored| stored.id == app.id)
                        .cloned()
                        .unwrap_or(app)
                })
                .collect();
            profile
        })
        .collect();
    Catalog {
        github_token,
        left_panel_percent,
        apps,
        active_profile,
        profiles,
    }
}

fn read_projection<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(T::default());
        }
        Err(error) => {
            return Err(format!("Could not read {}: {error}", path.display()));
        }
    };
    if is_toml(path) {
        toml::from_str(&text)
            .map_err(|error| format!("Could not parse {}: {error}", path.display()))
    } else {
        serde_json::from_str(&text)
            .map_err(|error| format!("Could not parse {}: {error}", path.display()))
    }
}

fn write_projection<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let text = if is_toml(path) {
        toml::to_string_pretty(value).map_err(|error| error.to_string())?
    } else {
        serde_json::to_string_pretty(value).map_err(|error| error.to_string())?
    };
    fs::write(path, text).map_err(|error| format!("Could not write {}: {error}", path.display()))
}

fn save_config(path: &Path, settings: &ConfigFile) -> Result<(), String> {
    write_projection(path, settings)
}

fn save_app_data(path: &Path, data: &AppData) -> Result<(), String> {
    write_projection(path, data)
}

pub fn download_dir() -> PathBuf {
    data_dir().join("downloads")
}

/// Top-level application log: checks, installs, uninstalls, and other Obtineo activity.
pub fn log_path() -> PathBuf {
    data_dir().join("logs").join("obtineo.log")
}

/// Per-app install and uninstall log for a tracked application.
pub fn log_path_for_app(app_name: &str) -> PathBuf {
    let safe_name: String = app_name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let directory = if safe_name.is_empty() {
        "unknown".to_string()
    } else {
        safe_name
    };
    data_dir().join("logs").join(directory).join("install.log")
}

/// Migrate epoch-prefixed entries written by older obtineo versions.
pub(crate) fn migrate_log(path: &Path) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let mut migrated = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        let (content, ending) = line
            .strip_suffix('\n')
            .map(|content| (content, "\n"))
            .unwrap_or((line, ""));
        let (content, carriage_return) = content
            .strip_suffix('\r')
            .map(|content| (content, "\r"))
            .unwrap_or((content, ""));
        let original = content;
        let content = migrate_log_line(content);
        changed |= content != original;
        migrated.push_str(&content);
        migrated.push_str(carriage_return);
        migrated.push_str(ending);
    }
    if changed {
        let _ = fs::write(path, migrated);
    }
}

fn migrate_log_line(line: &str) -> String {
    let Some(rest) = line.strip_prefix('[') else {
        return line.to_string();
    };
    let Some((timestamp, suffix)) = rest.split_once(']') else {
        return line.to_string();
    };
    if timestamp.is_empty()
        || !timestamp
            .chars()
            .all(|character| character.is_ascii_digit())
    {
        return line.to_string();
    }
    let Ok(epoch) = timestamp.parse::<i64>() else {
        return line.to_string();
    };
    let Some(datetime) = chrono::DateTime::from_timestamp(epoch, 0) else {
        return line.to_string();
    };
    let timestamp = datetime
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S");
    format!("[{timestamp}]{suffix}")
}

fn migrate_log_directory(directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            migrate_log_directory(&path);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("log") {
            migrate_log(&path);
        }
    }
}

/// Reads the last `limit` lines of a log file, oldest first.
pub fn recent_log_lines(path: &Path, limit: usize) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    migrate_log(path);
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .take(limit)
        .map(str::to_string)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

pub fn load_from_paths(
    settings_path: &Path,
    data_path: &Path,
    legacy_path: &Path,
) -> Result<Catalog, String> {
    if data_path.exists() {
        let config = read_projection::<ConfigFile>(settings_path)?;
        let mut data = read_projection::<AppData>(data_path)?;
        let legacy = load_from(settings_path)?;
        for app in legacy.apps {
            if !data.apps.iter().any(|existing| existing.id == app.id) {
                data.apps.push(app);
            }
        }
        let merged = merge_storage(config, data);
        save_app_data(data_path, &app_data_from_catalog(&merged))?;
        save_config(settings_path, &config_from_catalog(&merged))?;
        return Ok(merged);
    }

    if settings_path.exists() {
        let config = read_projection::<ConfigFile>(settings_path)?;
        let mut data = read_projection::<AppData>(settings_path)?;
        for app in load_from(settings_path)?.apps {
            if !data.apps.iter().any(|existing| existing.id == app.id) {
                data.apps.push(app);
            }
        }
        let merged = merge_storage(config, data);
        save_app_data(data_path, &app_data_from_catalog(&merged))?;
        save_config(settings_path, &config_from_catalog(&merged))?;
        return Ok(merged);
    }

    if legacy_path.exists() {
        let legacy = load_from(legacy_path)?;
        save_app_data(data_path, &app_data_from_catalog(&legacy))?;
        save_config(settings_path, &config_from_catalog(&legacy))?;
        return Ok(legacy);
    }

    // A new installation tracks Obtineo itself so its own updates are visible
    // alongside every other application. Existing configs and metadata are
    // deliberately left untouched by this branch.
    let mut fresh = Catalog::default();
    fresh.apps.push(default_obtineo_app());
    fresh.active_profile = system_profile_name();
    fresh.profiles.push(AppProfile {
        name: fresh.active_profile.clone(),
        apps: fresh.apps.clone(),
    });
    save_app_data(data_path, &app_data_from_catalog(&fresh))?;
    save_config(settings_path, &config_from_catalog(&fresh))?;
    Ok(fresh)
}

pub fn load() -> Result<Catalog, String> {
    migrate_log_directory(&data_dir().join("logs"));
    load_from_paths(&config_path(), &catalog_path(), &legacy_catalog_path())
}

pub fn load_from(path: &Path) -> Result<Catalog, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Catalog::default());
        }
        Err(error) => {
            return Err(format!("Could not read {}: {error}", path.display()));
        }
    };
    let catalog = if is_toml(path) {
        toml::from_str::<Catalog>(&text).map_err(|error| error.to_string())
    } else {
        serde_json::from_str::<Catalog>(&text).map_err(|error| error.to_string())
    };
    catalog.map_err(|error| format!("Could not parse {}: {error}", path.display()))
}

pub fn save(catalog: &Catalog) -> Result<(), String> {
    save_app_data(&catalog_path(), &app_data_from_catalog(catalog))?;
    save_config(&config_path(), &config_from_catalog(catalog))?;
    Ok(())
}

#[cfg(test)]
pub fn save_to(catalog: &Catalog, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let text = if is_toml(path) {
        toml::to_string_pretty(catalog).map_err(|error| error.to_string())
    } else {
        serde_json::to_string_pretty(catalog).map_err(|error| error.to_string())
    }?;
    fs::write(path, text).map_err(|error| format!("Could not write {}: {error}", path.display()))
}

fn is_toml(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some("toml")
}

fn default_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("obtineo")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(base) = absolute_env("XDG_CONFIG_HOME") {
            base.join("obtineo")
        } else {
            home_dir().join(".config").join("obtineo")
        }
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("obtineo")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(base) = absolute_env("XDG_DATA_HOME") {
            base.join("obtineo")
        } else {
            home_dir().join(".local").join("share").join("obtineo")
        }
    }
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TrackedApp;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("obtineo-{tag}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn missing_catalog_starts_empty() {
        let path = scratch_dir("missing").join("config.toml");
        let catalog = load_from(&path).unwrap();
        assert!(catalog.apps.is_empty());
    }

    #[test]
    fn fresh_storage_seeds_obtineo_without_duplicates() {
        let directory = scratch_dir("fresh-self-entry");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        let legacy_path = directory.join("catalog.json");

        let first = load_from_paths(&config_path, &metadata_path, &legacy_path).unwrap();
        assert_eq!(first.apps.len(), 1);
        assert_eq!(first.apps[0].name, "obtineo");
        assert_eq!(first.apps[0].url, "https://github.com/danielb2/obtineo");
        assert_eq!(first.apps[0].executable.as_deref(), Some("obtineo"));
        assert_eq!(
            first.apps[0].installed_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(first.active_profile, system_profile_name());
        assert_eq!(first.profiles[0].name, system_profile_name());
        assert!(config_path.exists());
        assert!(metadata_path.exists());

        let second = load_from_paths(&config_path, &metadata_path, &legacy_path).unwrap();
        assert_eq!(second.apps.len(), 1);
        assert_eq!(second.apps[0].name, "obtineo");
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn json_catalog_round_trips_for_legacy_files() {
        let directory = scratch_dir("json-round-trip");
        let path = directory.join("catalog.json");
        let mut catalog = Catalog::default();
        catalog.apps.push(TrackedApp::new(
            "fish".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            Some("3.6.0".to_string()),
        ));
        save_to(&catalog, &path).unwrap();
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.apps.len(), 1);
        assert_eq!(loaded.apps[0].name, "fish");
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn toml_catalog_round_trips() {
        let directory = scratch_dir("toml-round-trip");
        let path = directory.join("config.toml");
        let mut catalog = Catalog::default();
        catalog.github_token = Some("test-github-token".to_string());
        catalog.left_panel_percent = Some(35);
        catalog.apps.push(TrackedApp::new(
            "tmux".to_string(),
            "https://github.com/tmux/tmux".to_string(),
            None,
        ));
        save_to(&catalog, &path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("url = \"https://github.com/tmux/tmux\""));
        assert!(text.contains("left_panel_percent = 35"));
        assert!(!text.contains("[apps.source]"));
        assert!(!text.contains("type = \"repository\""));
        let loaded = load_from(&path).unwrap();
        assert_eq!(loaded.apps.len(), 1);
        assert_eq!(loaded.apps[0].name, "tmux");
        assert_eq!(loaded.github_token.as_deref(), Some("test-github-token"));
        assert_eq!(loaded.left_panel_percent, Some(35));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn config_and_metadata_are_stored_separately() {
        let directory = scratch_dir("split-storage");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        let mut catalog = Catalog::default();
        catalog.github_token = Some("test-token".to_string());
        catalog.left_panel_percent = Some(40);
        let mut app = TrackedApp::new(
            "fish".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            None,
        );
        app.release_notes = Some("Release notes".to_string());
        app.latest_version = Some("4.10.0".to_string());
        app.project_description = Some("Description".to_string());
        app.installation_method = Some("Homebrew".to_string());
        app.installed_version = Some("4.8.0".to_string());
        catalog.apps.push(app.clone());
        catalog.active_profile = "Test".to_string();
        catalog.profiles.push(AppProfile {
            name: "Test".to_string(),
            apps: vec![app],
        });
        save_config(&config_path, &config_from_catalog(&catalog)).unwrap();
        save_app_data(&metadata_path, &app_data_from_catalog(&catalog)).unwrap();

        let config_text = fs::read_to_string(&config_path).unwrap();
        assert!(!config_text.contains("[[apps]]"));
        assert!(config_text.contains("github_token"));
        assert!(config_text.contains("left_panel_percent"));
        assert!(!config_text.contains("releaseNotes"));
        assert!(!config_text.contains("latestVersion"));
        assert!(!config_text.contains("projectDescription"));
        assert!(!config_text.contains("installationMethod"));
        assert!(!config_text.contains("installedVersion"));
        assert!(!config_text.contains("active_profile"));
        assert!(config_text.contains("[[profiles]]"));
        let metadata_text = fs::read_to_string(&metadata_path).unwrap();
        assert!(metadata_text.contains("[[apps]]"));
        assert!(metadata_text.contains("releaseNotes"));
        assert!(metadata_text.contains("latestVersion"));
        assert!(metadata_text.contains("installedVersion"));
        assert!(metadata_text.contains("active_profile"));
        assert!(!metadata_text.contains("[[profiles]]"));
        assert!(!metadata_text.contains("github_token"));

        let config = read_projection::<ConfigFile>(&config_path).unwrap();
        let data = read_projection::<AppData>(&metadata_path).unwrap();
        let merged = merge_storage(config, data);
        assert_eq!(merged.github_token.as_deref(), Some("test-token"));
        assert_eq!(merged.left_panel_percent, Some(40));
        assert_eq!(merged.apps.len(), 1);
        assert_eq!(merged.apps[0].installed_version.as_deref(), Some("4.8.0"));
        assert_eq!(
            merged.apps[0].release_notes.as_deref(),
            Some("Release notes")
        );

        let loaded = load_from_paths(
            &config_path,
            &metadata_path,
            &directory.join("catalog.json"),
        )
        .unwrap();
        assert_eq!(loaded.apps.len(), 1);
        assert_eq!(loaded.apps[0].latest_version.as_deref(), Some("4.10.0"));
        assert_eq!(
            loaded.apps[0].release_notes.as_deref(),
            Some("Release notes")
        );
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn legacy_top_level_apps_are_not_rewritten_into_config() {
        let directory = scratch_dir("profile-only-config");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        std::fs::create_dir_all(&directory).unwrap();
        fs::write(
            &config_path,
            r#"[[apps]]
id = "legacy"
name = "legacy"
url = "https://github.com/owner/legacy"

[[profiles]]
name = "Linux"

[[profiles.apps]]
id = "linux"
name = "linux"
url = "https://github.com/owner/linux"
"#,
        )
        .unwrap();

        let loaded = load_from_paths(
            &config_path,
            &metadata_path,
            &directory.join("catalog.json"),
        )
        .unwrap();
        let config_text = fs::read_to_string(&config_path).unwrap();

        assert!(!config_text.contains("[[apps]]"));
        let linux = loaded
            .profiles
            .iter()
            .find(|profile| profile.name == "Linux")
            .unwrap();
        assert_eq!(linux.apps.len(), 1);
        assert_eq!(linux.apps[0].name, "linux");
        assert!(loaded
            .profiles
            .iter()
            .flat_map(|profile| profile.apps.iter())
            .all(|app| app.name != "legacy"));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn legacy_config_installed_version_migrates_to_metadata() {
        let directory = scratch_dir("installed-version-migration");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        let legacy_path = directory.join("catalog.json");
        std::fs::create_dir_all(&directory).unwrap();
        fs::write(
            &config_path,
            r#"active_profile = "Test"
[[apps]]
id = "legacy-app"
name = "fish"
url = "https://github.com/fish-shell/fish-shell"
installedVersion = "4.8.0"
"#,
        )
        .unwrap();

        let loaded = load_from_paths(&config_path, &metadata_path, &legacy_path).unwrap();
        assert_eq!(loaded.apps[0].installed_version.as_deref(), Some("4.8.0"));
        let config_text = fs::read_to_string(&config_path).unwrap();
        assert!(!config_text.contains("installedVersion"));
        let metadata_text = fs::read_to_string(&metadata_path).unwrap();
        assert!(metadata_text.contains("installedVersion = \"4.8.0\""));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn profiles_round_trip_with_independent_app_settings() {
        let directory = scratch_dir("profiles-round-trip");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        let legacy_path = directory.join("catalog.json");
        let mut mac_app = TrackedApp::new(
            "editor".to_string(),
            "https://github.com/owner/editor".to_string(),
            None,
        );
        mac_app.preferred_installation_method = Some("Homebrew".to_string());
        mac_app.installation_path = Some("/Applications/Editor.app".to_string());
        let mut alpine_app = TrackedApp::new(
            "editor".to_string(),
            "https://github.com/owner/editor".to_string(),
            None,
        );
        alpine_app.preferred_installation_method = Some("apk".to_string());
        let catalog = Catalog {
            active_profile: "Alpine".to_string(),
            apps: vec![alpine_app.clone()],
            profiles: vec![
                AppProfile {
                    name: "macOS".to_string(),
                    apps: vec![mac_app],
                },
                AppProfile {
                    name: "Alpine".to_string(),
                    apps: vec![alpine_app],
                },
            ],
            ..Catalog::default()
        };

        save_config(&config_path, &config_from_catalog(&catalog)).unwrap();
        save_app_data(&metadata_path, &app_data_from_catalog(&catalog)).unwrap();
        let loaded = load_from_paths(&config_path, &metadata_path, &legacy_path).unwrap();

        assert_eq!(loaded.active_profile, "Alpine");
        assert_eq!(loaded.apps.len(), 1);
        assert_eq!(
            loaded.apps[0].preferred_installation_method.as_deref(),
            Some("apk")
        );
        assert_eq!(loaded.profiles.len(), 2);
        assert_eq!(
            loaded.profiles[0].apps[0]
                .preferred_installation_method
                .as_deref(),
            Some("Homebrew")
        );
        assert_eq!(
            loaded.profiles[0].apps[0].installation_path.as_deref(),
            Some("/Applications/Editor.app")
        );
        assert_eq!(
            loaded.profiles[1].apps[0]
                .preferred_installation_method
                .as_deref(),
            Some("apk")
        );
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn legacy_profiles_and_machine_settings_migrate_to_metadata() {
        let directory = scratch_dir("profile-storage-migration");
        let config_path = directory.join("config.toml");
        let metadata_path = directory.join("metadata.toml");
        let legacy_path = directory.join("catalog.json");
        std::fs::create_dir_all(&directory).unwrap();
        fs::write(
            &config_path,
            r#"active_profile = "Laptop"
[[profiles]]
name = "Laptop"
[[profiles.apps]]
id = "fish-id"
name = "fish"
url = "https://github.com/fish-shell/fish-shell"
preferredInstallationMethod = "Homebrew"
packageName = "fish"
installedVersion = "4.8.0"
"#,
        )
        .unwrap();

        let loaded = load_from_paths(&config_path, &metadata_path, &legacy_path).unwrap();
        assert_eq!(loaded.active_profile, "Laptop");
        assert_eq!(loaded.apps.len(), 1);
        assert_eq!(
            loaded.apps[0].preferred_installation_method.as_deref(),
            Some("Homebrew")
        );
        assert_eq!(loaded.apps[0].package_name.as_deref(), Some("fish"));
        assert_eq!(loaded.apps[0].installed_version.as_deref(), Some("4.8.0"));
        let config_text = fs::read_to_string(&config_path).unwrap();
        assert!(!config_text.contains("active_profile"));
        assert!(config_text.contains("[[profiles]]"));
        assert!(config_text.contains("preferredInstallationMethod"));
        assert!(config_text.contains("packageName"));
        assert!(!config_text.contains("installedVersion"));
        let metadata_text = fs::read_to_string(&metadata_path).unwrap();
        assert!(metadata_text.contains("active_profile"));
        assert!(!metadata_text.contains("[[profiles]]"));
        assert!(metadata_text.contains("installedVersion"));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn legacy_epoch_log_timestamps_are_migrated() {
        let directory = scratch_dir("log-migration");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("obtineo.log");
        fs::write(&path, "[1700000000] old entry\n[not-an-epoch] keep me\n").unwrap();

        migrate_log(&path);

        let expected = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M:%S");
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains(&format!("[{expected}] old entry")));
        assert!(content.contains("[not-an-epoch] keep me"));
        assert!(!content.contains("[1700000000]"));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn per_app_log_paths_are_distinct() {
        let fish = log_path_for_app("fish");
        let joplin = log_path_for_app("Joplin");
        assert_ne!(fish, joplin);
        assert!(fish.ends_with("install.log"));
        assert!(joplin.ends_with("install.log"));
    }

    #[test]
    fn recent_log_lines_returns_the_last_lines_in_order() {
        let directory = scratch_dir("recent-log-lines");
        let path = directory.join("activity.log");
        assert!(recent_log_lines(&path, 3).is_empty());
        fs::create_dir_all(&directory).unwrap();
        fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(
            recent_log_lines(&path, 3),
            ["two".to_string(), "three".to_string(), "four".to_string()]
        );
        assert_eq!(recent_log_lines(&path, 0), Vec::<String>::new());
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn default_test_storage_is_isolated_from_production() {
        let _env_guard = STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let root = test_storage_dir();
        assert!(config_dir().starts_with(root));
        assert!(data_dir().starts_with(root));
        assert!(config_path().starts_with(root));
        assert!(catalog_path().starts_with(root));
        assert_ne!(config_dir(), default_config_dir());
        assert_ne!(data_dir(), default_data_dir());
    }
}

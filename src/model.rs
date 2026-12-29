use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

pub const ADD_USAGE: &str =
    "Usage: <github-url>  or  github <github-url> [executable] [version-flag]";

pub fn default_version_flag() -> String {
    "--version".to_string()
}

pub fn system_profile_name() -> String {
    std::process::Command::new("uname")
        .arg("-s")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

pub const OBTINEO_REPOSITORY_URL: &str = "https://github.com/danielb2/obtineo";

pub fn default_obtineo_app() -> TrackedApp {
    let mut app = TrackedApp::new(
        "obtineo".to_string(),
        OBTINEO_REPOSITORY_URL.to_string(),
        Some(env!("CARGO_PKG_VERSION").to_string()),
    );
    app.executable = Some("obtineo".to_string());
    app.version_flag = "--version".to_string();
    app.preferred_installation_method = Some("GitHub release asset".to_string());
    app
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PackageManagerVersion {
    pub manager: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TrackedApp {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default = "default_version_flag")]
    pub version_flag: String,
    /// Manual override. When absent, `detected_version` is used.
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub detected_version: Option<String>,
    #[serde(default)]
    pub package_latest_version: Option<String>,
    #[serde(default)]
    pub installation_method: Option<String>,
    /// User-selected installation method for both install and update.
    #[serde(default)]
    pub preferred_installation_method: Option<String>,
    /// Package name override used by the selected package manager.
    #[serde(default)]
    pub package_name: Option<String>,
    #[serde(default)]
    pub installation_path: Option<String>,
    #[serde(default)]
    pub package_manager_versions: Vec<PackageManagerVersion>,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub project_description: Option<String>,
    #[serde(default)]
    pub disabled: bool,
    pub latest_version: Option<String>,
    #[serde(default)]
    pub latest_release_date: Option<String>,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
    pub last_error: Option<String>,
}

impl TrackedApp {
    pub fn new(name: String, url: String, installed_version: Option<String>) -> Self {
        Self {
            id: next_id(),
            name,
            url,
            executable: None,
            version_flag: default_version_flag(),
            installed_version,
            detected_version: None,
            package_latest_version: None,
            installation_method: None,
            preferred_installation_method: None,
            package_name: None,
            installation_path: None,
            package_manager_versions: Vec::new(),
            release_notes: None,
            project_description: None,
            disabled: false,
            latest_version: None,
            latest_release_date: None,
            asset_url: None,
            asset_name: None,
            last_error: None,
        }
    }

    pub fn effective_installed_version(&self) -> Option<&str> {
        self.installed_version
            .as_deref()
            .or(self.detected_version.as_deref())
    }

    pub fn is_macos_app(&self) -> bool {
        self.asset_name.as_deref().is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name.ends_with(".dmg") || name.ends_with(".pkg") || name.ends_with(".app.zip")
        })
    }

    pub fn update_available(&self) -> bool {
        if self.disabled {
            return false;
        }
        match (
            self.effective_installed_version(),
            self.latest_version.as_deref(),
        ) {
            (Some(installed), Some(latest)) => is_newer(latest, installed),
            _ => false,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_panel_percent: Option<u16>,
    #[serde(default)]
    pub apps: Vec<TrackedApp>,
    #[serde(default)]
    pub active_profile: String,
    #[serde(default)]
    pub profiles: Vec<AppProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppProfile {
    pub name: String,
    #[serde(default)]
    pub apps: Vec<TrackedApp>,
}

pub fn parse_add_input(input: &str) -> Result<TrackedApp, String> {
    let input = input.trim();
    if input.starts_with("http://") || input.starts_with("https://") {
        return parse_github(&["github", input]);
    }
    let parts: Vec<&str> = input.split_whitespace().collect();
    let Some(kind) = parts.first() else {
        return Err(ADD_USAGE.to_string());
    };

    match *kind {
        "github" => parse_github(&parts),
        "repo" => parse_repository(&parts),
        _ => Err(ADD_USAGE.to_string()),
    }
}

fn parse_github(parts: &[&str]) -> Result<TrackedApp, String> {
    if !(2..=4).contains(&parts.len()) {
        return Err(ADD_USAGE.to_string());
    }
    let (name, url) = parse_github_url(parts[1])?;
    let (inferred_executable, inferred_version_flag) = infer_cli_settings(&name);
    let mut app = TrackedApp::new(name, url, None);
    app.executable = Some(
        parts
            .get(2)
            .map(|value| (*value).to_string())
            .unwrap_or(inferred_executable),
    );
    app.version_flag = parts
        .get(3)
        .map(|value| (*value).to_string())
        .unwrap_or(inferred_version_flag);
    Ok(app)
}

fn infer_cli_settings(repository: &str) -> (String, String) {
    match repository {
        "fish-shell" => ("fish".to_string(), "--version".to_string()),
        "tmux" => ("tmux".to_string(), "-V".to_string()),
        _ => (repository.to_string(), default_version_flag()),
    }
}

fn parse_repository(parts: &[&str]) -> Result<TrackedApp, String> {
    if !(2..=3).contains(&parts.len()) {
        return Err(ADD_USAGE.to_string());
    }
    let (name, url) = parse_github_url(parts[1])?;
    let installed = parts.get(2).map(|value| (*value).to_string());
    Ok(TrackedApp::new(name, url, installed))
}

fn parse_github_url(value: &str) -> Result<(String, String), String> {
    let parsed =
        Url::parse(value).map_err(|_| "Enter a valid GitHub repository URL.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Repository URLs must use http or https.".to_string());
    }
    let host = parsed.host_str().unwrap_or_default();
    if host != "github.com" && !host.ends_with(".github.com") {
        return Err("Only GitHub repository URLs are supported.".to_string());
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .ok_or_else(|| "The repository URL has no path.".to_string())?
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.len() < 2 {
        return Err("Use a URL like https://github.com/owner/repository.".to_string());
    }
    let repository = segments[1].trim_end_matches(".git");
    if repository.is_empty() {
        return Err("The repository URL has no repository name.".to_string());
    }
    Ok((repository.to_string(), parsed.to_string()))
}

fn next_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn is_newer(latest: &str, installed: &str) -> bool {
    let latest_parts = version_parts(latest);
    let installed_parts = version_parts(installed);
    if latest_parts.is_empty() || installed_parts.is_empty() {
        return false;
    }
    for index in 0..latest_parts.len().max(installed_parts.len()) {
        let latest_part = latest_parts.get(index).copied().unwrap_or(0);
        let installed_part = installed_parts.get(index).copied().unwrap_or(0);
        if latest_part != installed_part {
            return latest_part > installed_part;
        }
    }
    false
}

fn version_parts(value: &str) -> Vec<u64> {
    value
        .split(|character: char| !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_cli_configuration() {
        let fish =
            parse_add_input("github https://github.com/fish-shell/fish-shell fish --version")
                .unwrap();
        assert_eq!(fish.executable.as_deref(), Some("fish"));
        assert_eq!(fish.version_flag, "--version");

        let tmux = parse_add_input("github https://github.com/tmux/tmux tmux -V").unwrap();
        assert_eq!(tmux.executable.as_deref(), Some("tmux"));
        assert_eq!(tmux.version_flag, "-V");

        let default_flag = parse_add_input("github https://github.com/owner/repo myapp").unwrap();
        assert_eq!(default_flag.version_flag, "--version");
    }

    #[test]
    fn bare_github_url_infers_cli_settings() {
        let fish = parse_add_input("https://github.com/fish-shell/fish-shell").unwrap();
        assert_eq!(fish.executable.as_deref(), Some("fish"));
        assert_eq!(fish.version_flag, "--version");

        let tmux = parse_add_input("https://github.com/tmux/tmux").unwrap();
        assert_eq!(tmux.executable.as_deref(), Some("tmux"));
        assert_eq!(tmux.version_flag, "-V");

        let other = parse_add_input("https://github.com/owner/repository").unwrap();
        assert_eq!(other.executable.as_deref(), Some("repository"));
        assert_eq!(other.version_flag, "--version");
    }

    #[test]
    fn legacy_repository_input_still_works() {
        let repository = parse_add_input("repo https://github.com/owner/repo 1.0.0").unwrap();
        assert_eq!(repository.name, "repo");
        assert_eq!(repository.installed_version.as_deref(), Some("1.0.0"));
        assert_eq!(repository.url, "https://github.com/owner/repo");
    }

    #[test]
    fn rejects_non_github_repositories() {
        assert!(parse_add_input("github https://example.com/owner/repo").is_err());
        assert!(parse_add_input("https://example.com/owner/repo").is_err());
        assert!(parse_add_input("github not-a-url").is_err());
    }

    #[test]
    fn disabled_apps_do_not_report_updates() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            None,
        );
        app.detected_version = Some("1.0.0".to_string());
        app.latest_version = Some("2.0.0".to_string());
        assert!(app.update_available());
        app.disabled = true;
        assert!(!app.update_available());
    }

    #[test]
    fn identifies_macos_app_assets() {
        let mut app = parse_add_input("https://github.com/joplin/joplin").unwrap();
        app.asset_name = Some("Joplin-3.4.5.dmg".to_string());
        assert!(app.is_macos_app());
        app.asset_name = Some("Joplin-3.4.5-linux.AppImage".to_string());
        assert!(!app.is_macos_app());
    }

    #[test]
    fn compares_numeric_versions() {
        assert!(is_newer("2.1.0", "2.0.9"));
        assert!(is_newer("v1.10.0", "1.9.9"));
        assert!(!is_newer("1.2.0", "1.2.0"));
        assert!(!is_newer("1.2.0", "1.2.1"));
        assert!(!is_newer("unknown", "1.2.0"));
    }
}

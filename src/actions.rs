use crate::catalog;
use crate::model::{is_newer, PackageManagerVersion, TrackedApp};
use serde_json::Value;
use std::cell::RefCell;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateOutcome {
    pub message: String,
    pub executable: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Homebrew,
    Apt,
    Apk,
    Mise,
    Asdf,
    Pacman,
    Dnf,
    Nix,
    Winget,
    Choco,
}

impl PackageManager {
    pub fn label(self) -> &'static str {
        match self {
            Self::Homebrew => "Homebrew",
            Self::Apt => "apt",
            Self::Apk => "apk",
            Self::Mise => "mise",
            Self::Asdf => "asdf",
            Self::Pacman => "pacman",
            Self::Dnf => "dnf",
            Self::Nix => "nix",
            Self::Winget => "winget",
            Self::Choco => "choco",
        }
    }

    pub fn from_label(label: &str) -> Option<Self> {
        all_package_managers()
            .into_iter()
            .find(|manager| manager.label().eq_ignore_ascii_case(label.trim()))
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::Homebrew => "brew",
            Self::Apt => "apt-get",
            Self::Apk => "apk",
            Self::Mise => "mise",
            Self::Asdf => "asdf",
            Self::Pacman => "pacman",
            Self::Dnf => "dnf",
            Self::Nix => "nix-env",
            Self::Winget => "winget",
            Self::Choco => "choco",
        }
    }

    pub fn is_available_in_path(self) -> bool {
        executable_in_path(self.program())
    }
}

#[derive(Debug, Clone)]
struct PackageInstallation {
    manager: PackageManager,
    name: String,
    version: Option<String>,
    latest_version: Option<String>,
    install: bool,
}

fn package_names(app: &TrackedApp) -> Vec<String> {
    let repository = app
        .url
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .trim_end_matches(".git");
    let mut names = Vec::new();
    let mut push = |value: &str| {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        if !names.iter().any(|existing| existing == value) {
            names.push(value.to_string());
        }
        let lowercase = value.to_lowercase();
        if lowercase != value && !names.contains(&lowercase) {
            names.push(lowercase);
        }
    };
    push(app.executable.as_deref().unwrap_or_default());
    push(&app.name);
    push(repository);
    names
}

fn executable_in_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    executable_in_path_from(program, &paths)
}

#[cfg(not(windows))]
fn executable_in_path_from(program: &str, paths: &std::ffi::OsStr) -> bool {
    std::env::split_paths(paths).any(|directory| is_executable_file(&directory.join(program)))
}

#[cfg(windows)]
fn executable_in_path_from(program: &str, paths: &std::ffi::OsStr) -> bool {
    std::env::split_paths(paths).any(|directory| {
        is_executable_file(&directory.join(program))
            || ["exe", "cmd", "bat"]
                .iter()
                .any(|extension| directory.join(format!("{program}.{extension}")).is_file())
    })
}

fn package_args(prefix: &[&str], name: &str, suffix: &[&str]) -> Vec<String> {
    prefix
        .iter()
        .map(|value| value.to_string())
        .chain(std::iter::once(name.to_string()))
        .chain(suffix.iter().map(|value| value.to_string()))
        .collect()
}

fn package_detect_commands(
    manager: PackageManager,
    name: &str,
) -> Vec<(&'static str, Vec<String>)> {
    match manager {
        PackageManager::Homebrew => vec![
            ("brew", package_args(&["list", "--versions"], name, &[])),
            (
                "brew",
                package_args(&["list", "--cask", "--versions"], name, &[]),
            ),
        ],
        PackageManager::Apt => vec![(
            "dpkg-query",
            package_args(&["-W", "-f=${Version}"], name, &[]),
        )],
        PackageManager::Apk => vec![("apk", package_args(&["info", "-v"], name, &[]))],
        PackageManager::Mise => vec![("mise", package_args(&["current"], name, &[]))],
        PackageManager::Asdf => vec![("asdf", package_args(&["list"], name, &[]))],
        PackageManager::Pacman => vec![("pacman", package_args(&["-Q"], name, &[]))],
        PackageManager::Dnf => vec![("dnf", package_args(&["list", "--installed"], name, &[]))],
        PackageManager::Nix => vec![("nix-env", package_args(&["-q"], name, &[]))],
        PackageManager::Winget => vec![(
            "winget",
            package_args(&["list", "--id"], name, &["--exact"]),
        )],
        PackageManager::Choco => vec![(
            "choco",
            package_args(&["list", "--local-only", "--exact"], name, &[]),
        )],
    }
}

fn package_latest_commands(
    manager: PackageManager,
    name: &str,
) -> Vec<(&'static str, Vec<String>)> {
    match manager {
        PackageManager::Homebrew => vec![("brew", package_args(&["info", "--json=v2"], name, &[]))],
        PackageManager::Apt => vec![("apt-cache", package_args(&["policy"], name, &[]))],
        PackageManager::Apk => vec![("apk", package_args(&["search", "--exact"], name, &[]))],
        PackageManager::Mise => vec![("mise", package_args(&["latest"], name, &[]))],
        PackageManager::Asdf => vec![("asdf", package_args(&["latest"], name, &[]))],
        PackageManager::Pacman => vec![("pacman", package_args(&["-Si"], name, &[]))],
        PackageManager::Dnf => vec![("dnf", package_args(&["list", "--available"], name, &[]))],
        PackageManager::Nix => vec![("nix-env", package_args(&["-qaP"], name, &[]))],
        PackageManager::Winget => vec![(
            "winget",
            package_args(&["show", "--id"], name, &["--exact"]),
        )],
        PackageManager::Choco => vec![(
            "choco",
            package_args(&["list", "--all-versions", "--exact"], name, &[]),
        )],
    }
}

fn homebrew_latest_version(metadata: &Value) -> Option<String> {
    let package = metadata
        .get("formulae")
        .and_then(Value::as_array)
        .and_then(|packages| packages.first())
        .or_else(|| {
            metadata
                .get("casks")
                .and_then(Value::as_array)
                .and_then(|packages| packages.first())
        })
        .or_else(|| metadata.as_array().and_then(|packages| packages.first()))?;
    package
        .get("versions")
        .and_then(|versions| versions.get("stable"))
        .and_then(Value::as_str)
        .or_else(|| package.get("version").and_then(Value::as_str))
        .map(str::to_string)
}

fn detect_package_latest(manager: PackageManager, name: &str) -> Option<String> {
    if !manager.is_available_in_path() {
        return None;
    }
    for (program, args) in package_latest_commands(manager, name) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let Ok(output) = run_command_quiet(program, &args, true) else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.trim().is_empty() {
            continue;
        }
        if manager == PackageManager::Homebrew {
            if let Ok(metadata) = serde_json::from_slice::<Value>(&output.stdout) {
                if let Some(version) = homebrew_latest_version(&metadata) {
                    return Some(version);
                }
            }
            continue;
        }
        if manager == PackageManager::Apk {
            if let Some(version) = parse_apk_package_version(&stdout, name) {
                return Some(version);
            }
            continue;
        }
        if let Some(version) = parse_package_version(&output) {
            return Some(version);
        }
    }
    None
}

fn all_package_managers() -> Vec<PackageManager> {
    vec![
        PackageManager::Homebrew,
        PackageManager::Apt,
        PackageManager::Apk,
        PackageManager::Mise,
        PackageManager::Asdf,
        PackageManager::Pacman,
        PackageManager::Dnf,
        PackageManager::Nix,
        PackageManager::Winget,
        PackageManager::Choco,
    ]
}

fn package_managers_for_platform() -> Vec<PackageManager> {
    match std::env::consts::OS {
        "macos" => vec![
            PackageManager::Homebrew,
            PackageManager::Mise,
            PackageManager::Asdf,
            PackageManager::Nix,
        ],
        "linux" => vec![
            PackageManager::Homebrew,
            PackageManager::Apt,
            PackageManager::Apk,
            PackageManager::Pacman,
            PackageManager::Dnf,
            PackageManager::Mise,
            PackageManager::Asdf,
            PackageManager::Nix,
        ],
        "windows" => vec![
            PackageManager::Mise,
            PackageManager::Asdf,
            PackageManager::Winget,
            PackageManager::Choco,
        ],
        _ => vec![
            PackageManager::Homebrew,
            PackageManager::Apt,
            PackageManager::Apk,
            PackageManager::Mise,
            PackageManager::Asdf,
            PackageManager::Pacman,
            PackageManager::Dnf,
            PackageManager::Nix,
            PackageManager::Winget,
            PackageManager::Choco,
        ],
    }
}

fn package_managers_for_app(app: &TrackedApp) -> Vec<PackageManager> {
    if let Some(method) = app.preferred_installation_method.as_deref() {
        if method.eq_ignore_ascii_case("auto") {
            // Treat an explicitly persisted auto value like an unset preference.
        } else if method.eq_ignore_ascii_case("GitHub release asset") {
            return Vec::new();
        } else {
            return PackageManager::from_label(method).into_iter().collect();
        }
    }

    // A saved GitHub asset method is an explicit fallback, not a request to
    // probe every package manager again. An explicit package-manager preference
    // above still takes precedence.
    if app
        .installation_method
        .as_deref()
        .is_some_and(|method| method.eq_ignore_ascii_case("GitHub release asset"))
    {
        return Vec::new();
    }

    let mut managers: Vec<PackageManager> = package_managers_for_platform()
        .into_iter()
        .filter(|manager| manager.is_available_in_path())
        .collect();
    if let Some(method) = app.installation_method.as_deref() {
        if let Some(index) = managers
            .iter()
            .position(|manager| manager.label().eq_ignore_ascii_case(method))
        {
            let saved = managers.remove(index);
            managers.insert(0, saved);
        }
    }
    managers
}

fn available_package_managers_from(paths: &std::ffi::OsStr) -> Vec<PackageManager> {
    all_package_managers()
        .into_iter()
        .filter(|manager| executable_in_path_from(manager.program(), paths))
        .collect()
}

pub fn available_package_managers() -> Vec<PackageManager> {
    std::env::var_os("PATH")
        .map(|paths| available_package_managers_from(&paths))
        .unwrap_or_default()
}

pub fn installation_method_choices() -> Vec<String> {
    let mut choices = vec!["auto".to_string(), "GitHub release asset".to_string()];
    choices.extend(
        available_package_managers()
            .into_iter()
            .map(|manager| manager.label().to_string()),
    );
    choices
}

pub fn normalize_installation_method(value: &str) -> Result<Option<String>, String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    if value.eq_ignore_ascii_case("github")
        || value.eq_ignore_ascii_case("github release asset")
        || value.eq_ignore_ascii_case("release asset")
    {
        return Ok(Some("GitHub release asset".to_string()));
    }
    if let Some(manager) = PackageManager::from_label(value) {
        return Ok(Some(manager.label().to_string()));
    }
    Err(format!(
        "Unknown installation method '{value}'. Use auto, GitHub release asset, or an available package manager."
    ))
}

fn package_names_for_manager(app: &TrackedApp, manager: PackageManager) -> Vec<String> {
    let selected_method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref());
    if selected_method.is_some_and(|method| method.eq_ignore_ascii_case(manager.label())) {
        if let Some(name) = app
            .package_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            return vec![name.to_string()];
        }
    }
    package_names(app)
}

pub fn package_manager_versions(app: &TrackedApp) -> Vec<PackageManagerVersion> {
    available_package_managers()
        .into_iter()
        .map(|manager| {
            let version = package_names_for_manager(app, manager)
                .iter()
                .find_map(|name| detect_package_latest(manager, name));
            PackageManagerVersion {
                manager: manager.label().to_string(),
                version,
            }
        })
        .collect()
}

fn cached_package_latest(app: &TrackedApp) -> Option<String> {
    let cached = app.package_latest_version.as_deref()?;
    let github_latest = app.latest_version.as_deref()?;
    package_versions_match(cached, github_latest).then(|| cached.to_string())
}

fn detect_package_installation(app: &TrackedApp) -> Option<PackageInstallation> {
    let managers = package_managers_for_app(app);
    for manager in managers.iter().copied() {
        if !manager.is_available_in_path() {
            continue;
        }
        for name in package_names_for_manager(app, manager) {
            for (program, args) in package_detect_commands(manager, &name) {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                let Ok(output) = run_command_quiet(program, &args, false) else {
                    continue;
                };
                if !output.status.success() {
                    continue;
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                if stdout.trim().is_empty()
                    || stdout
                        .to_lowercase()
                        .contains("no applicable installers found")
                {
                    continue;
                }
                let version = match manager {
                    PackageManager::Mise => parse_mise_current_version(&stdout),
                    PackageManager::Apk => parse_apk_package_version(&stdout, &name),
                    _ => parse_package_version(&output),
                };
                let latest_version =
                    cached_package_latest(app).or_else(|| detect_package_latest(manager, &name));
                return Some(PackageInstallation {
                    manager,
                    latest_version,
                    name,
                    version,
                    install: false,
                });
            }
        }
    }
    None
}

fn preferred_package_installation(app: &TrackedApp) -> Option<PackageInstallation> {
    let method = app.preferred_installation_method.as_deref()?;
    if method.eq_ignore_ascii_case("auto") || method.eq_ignore_ascii_case("GitHub release asset") {
        return None;
    }
    let manager = PackageManager::from_label(method)?;
    if !manager.is_available_in_path() {
        return None;
    }
    let name = package_names_for_manager(app, manager).into_iter().next()?;
    let latest_version = app
        .package_manager_versions
        .iter()
        .find(|entry| entry.manager.eq_ignore_ascii_case(manager.label()))
        .and_then(|entry| entry.version.clone());
    Some(PackageInstallation {
        manager,
        name,
        version: None,
        latest_version,
        install: true,
    })
}

fn parse_package_version(output: &Output) -> Option<String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version_output(&stdout).or_else(|| {
        stdout.lines().rev().find_map(|line| {
            let value = line.split_whitespace().last()?;
            clean_version(value)
        })
    })
}

fn parse_apk_package_version(output: &str, package: &str) -> Option<String> {
    let prefix = format!("{package}-");
    output.lines().find_map(|line| {
        let token = line.split_whitespace().next()?;
        let version = token.strip_prefix(&prefix)?;
        version
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_digit())
            .then(|| version.to_string())
    })
}

fn parse_mise_current_version(output: &str) -> Option<String> {
    output.lines().rev().find_map(|line| {
        let value = line.split_whitespace().last()?;
        clean_version(value.rsplit('@').next().unwrap_or(value))
    })
}

fn package_versions_match(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    if !left.chars().any(|character| character.is_ascii_digit())
        || !right.chars().any(|character| character.is_ascii_digit())
    {
        return false;
    }
    !is_newer(left, right) && !is_newer(right, left)
}

fn verify_mise_update(installation: &PackageInstallation) -> Result<(), String> {
    let output = run_command("mise", &["current", &installation.name], true)
        .map_err(|error| format!("Could not verify the mise update: {error}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Could not verify the mise update: {}",
            error.trim()
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let active = parse_mise_current_version(&stdout).ok_or_else(|| {
        format!(
            "mise did not report an active version for {}.",
            installation.name
        )
    })?;
    if let Some(expected) = installation.latest_version.as_deref() {
        if !package_versions_match(&active, expected) {
            return Err(format!(
                "mise update did not install {expected}; active version is {active}."
            ));
        }
    }
    if installation
        .version
        .as_deref()
        .is_some_and(|previous| package_versions_match(previous, &active))
    {
        return Err(format!(
            "mise upgrade did not change the active version ({active})."
        ));
    }
    Ok(())
}

fn package_update_command(
    manager: PackageManager,
    name: &str,
) -> (&'static str, Vec<String>, bool) {
    match manager {
        PackageManager::Homebrew => ("brew", package_args(&["upgrade"], name, &[]), false),
        PackageManager::Apt => (
            "apt-get",
            package_args(&["install", "--only-upgrade", "-y"], name, &[]),
            true,
        ),
        PackageManager::Apk => ("apk", package_args(&["add", "--upgrade"], name, &[]), true),
        PackageManager::Mise => (
            "mise",
            package_args(&["upgrade", "--bump"], name, &[]),
            false,
        ),
        PackageManager::Asdf => ("asdf", package_args(&["install"], name, &["latest"]), false),
        PackageManager::Pacman => (
            "pacman",
            package_args(&["-S", "--noconfirm"], name, &[]),
            true,
        ),
        PackageManager::Dnf => ("dnf", package_args(&["upgrade", "-y"], name, &[]), true),
        PackageManager::Nix => ("nix-env", package_args(&["-u"], name, &[]), false),
        PackageManager::Winget => (
            "winget",
            package_args(&["upgrade", "--id"], name, &["--exact", "--silent"]),
            false,
        ),
        PackageManager::Choco => ("choco", package_args(&["upgrade"], name, &["-y"]), false),
    }
}

fn package_install_command(
    manager: PackageManager,
    name: &str,
) -> (&'static str, Vec<String>, bool) {
    match manager {
        PackageManager::Homebrew => ("brew", package_args(&["install"], name, &[]), false),
        PackageManager::Apt => ("apt-get", package_args(&["install", "-y"], name, &[]), true),
        PackageManager::Apk => ("apk", package_args(&["add"], name, &[]), true),
        PackageManager::Mise => (
            "mise",
            package_args(&["use"], &format!("{name}@latest"), &[]),
            false,
        ),
        PackageManager::Asdf => ("asdf", package_args(&["install"], name, &["latest"]), false),
        PackageManager::Pacman => (
            "pacman",
            package_args(&["-S", "--noconfirm"], name, &[]),
            true,
        ),
        PackageManager::Dnf => ("dnf", package_args(&["install", "-y"], name, &[]), true),
        PackageManager::Nix => ("nix-env", package_args(&["-i"], name, &[]), false),
        PackageManager::Winget => (
            "winget",
            package_args(&["install", "--id"], name, &["--exact", "--silent"]),
            false,
        ),
        PackageManager::Choco => ("choco", package_args(&["install"], name, &["-y"]), false),
    }
}

fn package_operation_command(
    installation: &PackageInstallation,
) -> (&'static str, Vec<String>, bool) {
    if installation.install {
        package_install_command(installation.manager, &installation.name)
    } else {
        package_update_command(installation.manager, &installation.name)
    }
}

fn package_uninstall_command(
    manager: PackageManager,
    name: &str,
    version: Option<&str>,
) -> Option<(&'static str, Vec<String>, bool)> {
    match manager {
        PackageManager::Homebrew => Some(("brew", package_args(&["uninstall"], name, &[]), false)),
        PackageManager::Apt => Some(("apt-get", package_args(&["remove", "-y"], name, &[]), true)),
        PackageManager::Apk => Some(("apk", package_args(&["del"], name, &[]), true)),
        PackageManager::Mise => Some(("mise", package_args(&["uninstall"], name, &[]), false)),
        PackageManager::Asdf => Some((
            "asdf",
            package_args(&["uninstall"], name, &[version.unwrap_or("latest")]),
            false,
        )),
        PackageManager::Pacman => Some((
            "pacman",
            package_args(&["-R", "--noconfirm"], name, &[]),
            true,
        )),
        PackageManager::Dnf => Some(("dnf", package_args(&["remove", "-y"], name, &[]), true)),
        PackageManager::Nix => Some(("nix-env", package_args(&["-e"], name, &[]), false)),
        PackageManager::Winget => Some((
            "winget",
            package_args(&["uninstall", "--id"], name, &["--exact", "--silent"]),
            false,
        )),
        PackageManager::Choco => {
            Some(("choco", package_args(&["uninstall"], name, &["-y"]), false))
        }
    }
}

fn update_with_package_manager<F>(
    installation: &PackageInstallation,
    on_progress: &mut F,
) -> Result<String, String>
where
    F: FnMut(Progress),
{
    let (program, args, privileged) = package_operation_command(installation);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    on_progress(Progress::Installing);
    if privileged {
        run_privileged(program, &args)?;
    } else {
        run_command(program, &args, true)?;
    }
    on_progress(Progress::Verifying);
    if installation.manager == PackageManager::Mise {
        verify_mise_update(installation)?;
    }
    Ok(format!(
        "{} {} with {}.",
        if installation.install {
            "Installed"
        } else {
            "Updated"
        },
        installation.name,
        installation.manager.label()
    ))
}

fn uninstall_with_package_manager<F>(
    installation: &PackageInstallation,
    on_progress: &mut F,
) -> Result<String, String>
where
    F: FnMut(Progress),
{
    let (program, args, privileged) = package_uninstall_command(
        installation.manager,
        &installation.name,
        installation.version.as_deref(),
    )
    .ok_or_else(|| {
        format!(
            "{} does not support uninstalling {}.",
            installation.manager.label(),
            installation.name
        )
    })?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    on_progress(Progress::Uninstalling);
    log_event(&format!(
        "Uninstalling {} with {}...",
        installation.name,
        installation.manager.label()
    ));
    if privileged {
        run_privileged(program, &args)?;
    } else {
        run_command(program, &args, true)?;
    }
    on_progress(Progress::Verifying);
    Ok(format!(
        "Uninstalled {} with {}.",
        installation.name,
        installation.manager.label()
    ))
}

pub fn detect_installed_version(app: &mut TrackedApp) -> Result<Option<String>, String> {
    app.installation_path = None;
    let result = detect_installed_version_inner(app);
    // Cache the latest version for every manager that is actually on PATH.
    // Missing managers are skipped by detect_package_latest without logging.
    app.package_manager_versions = package_manager_versions(app);
    result
}

fn detect_installed_version_inner(app: &mut TrackedApp) -> Result<Option<String>, String> {
    if let Some(installation) = detect_package_installation(app) {
        app.installation_method = Some(installation.manager.label().to_string());
        app.package_latest_version = installation.latest_version.clone();
        app.installation_path = detect_package_install_path(
            installation.manager,
            &installation.name,
            app.executable.as_deref(),
        )
        .or_else(|| detect_executable_path(app));
        if let Some(version) = installation.version {
            return Ok(Some(version));
        }
    } else {
        app.installation_method = Some("GitHub release asset".to_string());
        app.installation_path = detect_executable_path(app);
    }

    #[cfg(target_os = "macos")]
    if let Some(path) = detect_macos_app_path(app) {
        app.installation_path = Some(path);
    }

    #[cfg(target_os = "macos")]
    if app.is_macos_app() {
        if let Some(version) = detect_macos_app_version(app) {
            return Ok(Some(version));
        }
    }

    let mut command_error = None;
    if let Some(executable) = app.executable.as_deref() {
        let version_flag = if app.version_flag.is_empty() {
            "--version"
        } else {
            app.version_flag.as_str()
        };
        match run_command_quiet(executable, &[version_flag], false) {
            Ok(output) => {
                if let Some(version) =
                    parse_version_output(&String::from_utf8_lossy(&output.stdout))
                {
                    return Ok(Some(version));
                }
            }
            Err(error) => command_error = Some(error),
        }
    }

    #[cfg(target_os = "macos")]
    if let Some(version) = detect_macos_app_version(app) {
        return Ok(Some(version));
    }

    if let Some(error) = command_error {
        return Err(error);
    }

    Ok(None)
}

fn detect_executable_path(app: &TrackedApp) -> Option<String> {
    let executable = app.executable.as_deref()?.trim();
    if executable.is_empty() {
        return None;
    }
    let output = run_command_quiet("which", &[executable], false).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|path| !path.is_empty())
}

fn detect_package_install_path(
    manager: PackageManager,
    name: &str,
    executable: Option<&str>,
) -> Option<String> {
    if manager == PackageManager::Apk {
        return apk_install_path(name, executable);
    }
    let (program, args): (&str, Vec<&str>) = match manager {
        PackageManager::Homebrew => ("brew", vec!["--prefix", name]),
        PackageManager::Mise => ("mise", vec!["where", name]),
        _ => return None,
    };
    let output = run_command_quiet(program, &args, false).ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|path| !path.is_empty())
}

fn apk_install_path(name: &str, executable: Option<&str>) -> Option<String> {
    let output = run_command_quiet("apk", &["info", "-L", name], false).ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let executable = executable
        .and_then(|value| Path::new(value).file_name())
        .or_else(|| Path::new(name).file_name())?;
    stdout
        .lines()
        .map(str::trim)
        .find(|path| {
            Path::new(path)
                .file_name()
                .is_some_and(|file_name| file_name == executable)
                && Path::new(path).is_absolute()
        })
        .map(str::to_string)
}

#[cfg(target_os = "macos")]
fn detect_macos_app_version(app: &TrackedApp) -> Option<String> {
    detect_macos_app_path(app).and_then(|path| read_app_version(Path::new(&path)))
}

#[cfg(target_os = "macos")]
fn detect_macos_app_path(app: &TrackedApp) -> Option<String> {
    let names = app_bundle_names(app);
    for directory in macos_app_directories() {
        for name in &names {
            let bundle = directory.join(format!("{name}.app"));
            if bundle.is_dir() {
                return Some(bundle.display().to_string());
            }
        }
    }

    let normalized_names = normalized_app_names(app);
    for directory in macos_app_directories() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("app")
                || !path.is_dir()
            {
                continue;
            }
            let info = path.join("Contents/Info.plist");
            let bundle_names = [
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                read_plist_value(&info, "CFBundleDisplayName").unwrap_or_default(),
                read_plist_value(&info, "CFBundleName").unwrap_or_default(),
                read_plist_value(&info, "CFBundleIdentifier").unwrap_or_default(),
            ];
            if bundle_names
                .iter()
                .any(|name| normalized_names.contains(&normalize_app_name(name)))
                && path.is_dir()
            {
                return Some(path.display().to_string());
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_app_directories() -> Vec<PathBuf> {
    let mut directories = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
    ];
    directories.push(home_dir().join("Applications"));
    directories
}

fn app_bundle_names(app: &TrackedApp) -> Vec<String> {
    let mut names = Vec::new();
    for value in [
        app.name.as_str(),
        app.executable.as_deref().unwrap_or(&app.name),
    ] {
        for name in [value.to_string(), capitalize(value)] {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn capitalize(value: &str) -> String {
    let mut characters = value.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => String::new(),
    }
}

#[cfg(target_os = "macos")]
fn normalized_app_names(app: &TrackedApp) -> Vec<String> {
    let mut names = app_bundle_names(app);
    if let Some(asset) = &app.asset_name {
        if let Some(stem) = Path::new(asset).file_stem().and_then(|stem| stem.to_str()) {
            names.push(stem.to_string());
            for token in stem.split(|character: char| !character.is_ascii_alphanumeric()) {
                if token.len() >= 2 {
                    names.push(token.to_string());
                }
            }
        }
    }
    names
        .iter()
        .map(|name| normalize_app_name(name))
        .filter(|name| !name.is_empty())
        .collect()
}

#[cfg(target_os = "macos")]
fn normalize_app_name(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

#[cfg(target_os = "macos")]
fn read_app_version(bundle: &Path) -> Option<String> {
    let info = bundle.join("Contents/Info.plist");
    for key in ["CFBundleShortVersionString", "CFBundleVersion"] {
        if let Some(version) = read_plist_value(&info, key) {
            return Some(version);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn read_plist_value(info: &Path, key: &str) -> Option<String> {
    let info = info.to_str()?;
    let output = Command::new("defaults")
        .args(["read", info, key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn parse_version_output(output: &str) -> Option<String> {
    for line in output.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for (index, token) in tokens.iter().enumerate() {
            if normalize_token(token).eq_ignore_ascii_case("version") {
                if let Some(version) = tokens.get(index + 1).and_then(|token| clean_version(token))
                {
                    return Some(version);
                }
            }
        }
        if let Some(version) = tokens.iter().rev().find_map(|token| clean_version(token)) {
            return Some(version);
        }
    }
    None
}

fn normalize_token(token: &str) -> &str {
    token.trim_matches(|character: char| {
        !character.is_ascii_alphanumeric() && !"-_.+".contains(character)
    })
}

fn clean_version(token: &str) -> Option<String> {
    let cleaned = normalize_token(token);
    if !cleaned.chars().any(|character| character.is_ascii_digit()) {
        return None;
    }

    // Build identifiers such as Blood's `#33f2e756` are not release versions.
    // Keep numeric build versions and ordinary semantic versions intact.
    let looks_like_hex_hash = cleaned.len() >= 7
        && cleaned
            .chars()
            .all(|character| character.is_ascii_hexdigit())
        && cleaned
            .chars()
            .any(|character| character.is_ascii_alphabetic());
    (!looks_like_hex_hash).then(|| cleaned.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Downloading { downloaded: u64, total: Option<u64> },
    Extracting,
    Installing,
    Uninstalling,
    Verifying,
}

impl Progress {
    pub fn ratio(&self) -> f64 {
        match self {
            Self::Downloading { downloaded, total } => match total {
                Some(total) if *total > 0 => {
                    0.05 + 0.35 * (*downloaded as f64 / *total as f64).min(1.0)
                }
                _ => 0.2,
            },
            Self::Extracting => 0.5,
            Self::Installing | Self::Uninstalling => 0.75,
            Self::Verifying => 0.9,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Downloading { downloaded, total } => match total {
                Some(total) => format!(
                    "Downloading {} / {}",
                    format_bytes(*downloaded),
                    format_bytes(*total)
                ),
                None => format!("Downloading {}", format_bytes(*downloaded)),
            },
            Self::Extracting => "Extracting archive".to_string(),
            Self::Installing => "Installing application".to_string(),
            Self::Uninstalling => "Uninstalling application".to_string(),
            Self::Verifying => "Verifying operation".to_string(),
        }
    }
}

#[derive(Debug)]
pub enum UninstallError {
    PermissionDenied { path: PathBuf, reason: String },
    Failed(String),
}

impl std::fmt::Display for UninstallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PermissionDenied { path, reason } => {
                write!(
                    formatter,
                    "Permission denied removing {}: {reason}",
                    path.display()
                )
            }
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes >= 1_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

pub fn perform_update_cancellable<F>(
    app: &TrackedApp,
    cancel: Arc<AtomicBool>,
    password: Option<String>,
    on_progress: F,
) -> Result<UpdateOutcome, String>
where
    F: FnMut(Progress),
{
    set_active_cancel(cancel);
    set_active_password(password);
    let result = perform_update_with_progress(app, on_progress);
    clear_active_password();
    clear_active_cancel();
    result
}

pub fn perform_update_with_progress<F>(
    app: &TrackedApp,
    mut on_progress: F,
) -> Result<UpdateOutcome, String>
where
    F: FnMut(Progress),
{
    set_active_app_log(&app.name);
    log_event(&format!("Install started for {}.", app.name));
    let result = perform_update_inner_with_progress(app, &mut on_progress);
    match &result {
        Ok(outcome) => log_event(&format!(
            "Install completed for {}: {}",
            app.name, outcome.message
        )),
        Err(error) => log_event(&format!("Install failed for {}: {error}", app.name)),
    }
    clear_active_app_log();
    result
}

pub fn perform_uninstall_cancellable<F>(
    app: &TrackedApp,
    cancel: Arc<AtomicBool>,
    password: Option<String>,
    on_progress: F,
) -> Result<String, UninstallError>
where
    F: FnMut(Progress),
{
    set_active_cancel(cancel);
    set_active_password(password);
    let result = perform_uninstall_with_progress_detailed(app, on_progress);
    clear_active_password();
    clear_active_cancel();
    result
}

fn perform_uninstall_with_progress_detailed<F>(
    app: &TrackedApp,
    mut on_progress: F,
) -> Result<String, UninstallError>
where
    F: FnMut(Progress),
{
    set_active_app_log(&app.name);
    log_event(&format!("Uninstall started for {}.", app.name));
    let result = perform_uninstall_inner_with_progress(app, &mut on_progress);
    match &result {
        Ok(message) => log_event(&format!("Uninstall completed for {}: {message}", app.name)),
        Err(error) => log_event(&format!("Uninstall failed for {}: {error}", app.name)),
    }
    clear_active_app_log();
    result
}

fn perform_uninstall_inner_with_progress<F>(
    app: &TrackedApp,
    on_progress: &mut F,
) -> Result<String, UninstallError>
where
    F: FnMut(Progress),
{
    if let Some(installation) = detect_package_installation(app) {
        return uninstall_with_package_manager(&installation, on_progress)
            .map_err(UninstallError::Failed);
    }
    uninstall_installed_asset(app, on_progress)
}

fn uninstall_installed_asset<F>(
    app: &TrackedApp,
    on_progress: &mut F,
) -> Result<String, UninstallError>
where
    F: FnMut(Progress),
{
    on_progress(Progress::Uninstalling);
    let mut candidates = Vec::new();
    let mut names = app_bundle_names(app);
    names.push(app.name.clone());
    if let Some(executable) = app.executable.as_deref() {
        names.push(executable.to_string());
    }
    if let Some(asset) = app.asset_name.as_deref() {
        if let Some(stem) = Path::new(asset).file_stem().and_then(|stem| stem.to_str()) {
            names.push(stem.to_string());
        }
    }

    for name in &names {
        if !is_safe_component(name) {
            continue;
        }
        let capitalized = capitalize(name);
        let bundle_names = if capitalized == *name {
            vec![name.clone()]
        } else {
            vec![name.clone(), capitalized]
        };
        for bundle_name in bundle_names {
            candidates.push(
                home_dir()
                    .join("Applications")
                    .join(format!("{bundle_name}.app")),
            );
            #[cfg(target_os = "macos")]
            candidates.push(PathBuf::from("/Applications").join(format!("{bundle_name}.app")));
        }
        for file_name in [name.clone(), format!("{name}.AppImage")] {
            candidates.push(user_bin_dir().join(file_name));
        }
    }

    let mut removed = Vec::new();
    let mut last_error = None;
    for path in candidates {
        if !path.exists() {
            continue;
        }
        log_event(&format!("Removing {}.", path.display()));
        let result = if path.is_dir() {
            remove_installed_directory(&path)
        } else {
            fs::remove_file(&path).map_err(|error| UninstallError::Failed(error.to_string()))
        };
        match result {
            Ok(()) => removed.push(path.display().to_string()),
            Err(error @ UninstallError::PermissionDenied { .. }) => return Err(error),
            Err(UninstallError::Failed(error)) => last_error = Some(error),
        }
    }
    on_progress(Progress::Verifying);
    if removed.is_empty() {
        return Err(UninstallError::Failed(match last_error {
            Some(error) => format!("Could not remove installed files: {error}"),
            None => format!(
                "No installed files found for {}. Press x to stop tracking it.",
                app.name
            ),
        }));
    }
    Ok(format!(
        "Removed installed files for {}: {}",
        app.name,
        removed.join(", ")
    ))
}

fn remove_installed_directory(path: &Path) -> Result<(), UninstallError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error)
            if error.kind() == std::io::ErrorKind::PermissionDenied
                && (path.starts_with("/Applications")
                    || path.starts_with("/System/Applications")) =>
        {
            if active_password().is_some() {
                let path_string = path.to_string_lossy().to_string();
                run_privileged("rm", &["-rf", &path_string])
                    .map(|_| ())
                    .map_err(UninstallError::Failed)
            } else {
                Err(UninstallError::PermissionDenied {
                    path: path.to_path_buf(),
                    reason: error.to_string(),
                })
            }
        }
        Err(error) => Err(UninstallError::Failed(error.to_string())),
    }
}

fn is_safe_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && !value.contains('/')
        && !value.contains('\\')
}

fn operation_requires_root(app: &TrackedApp) -> bool {
    let method = app
        .preferred_installation_method
        .as_deref()
        .filter(|method| !method.eq_ignore_ascii_case("auto"))
        .or(app.installation_method.as_deref());
    if let Some(method) = method {
        if matches!(method, "apt" | "apk" | "pacman" | "dnf") {
            return true;
        }
        if matches!(
            method,
            "Homebrew" | "mise" | "asdf" | "nix" | "winget" | "choco"
        ) {
            return false;
        }
    }
    app.asset_name.as_deref().is_some_and(|asset| {
        let asset = asset.to_ascii_lowercase();
        asset.ends_with(".pkg") || asset.ends_with(".deb") || asset.ends_with(".rpm")
    })
}

pub fn update_requires_root(app: &TrackedApp) -> bool {
    operation_requires_root(app)
}

pub fn uninstall_requires_root(app: &TrackedApp) -> bool {
    operation_requires_root(app)
}

fn perform_update_inner_with_progress<F>(
    app: &TrackedApp,
    on_progress: &mut F,
) -> Result<UpdateOutcome, String>
where
    F: FnMut(Progress),
{
    if let Some(installation) = detect_package_installation(app) {
        return update_with_package_manager(&installation, on_progress).map(|message| {
            UpdateOutcome {
                message,
                executable: None,
            }
        });
    }
    if let Some(installation) = preferred_package_installation(app) {
        return update_with_package_manager(&installation, on_progress).map(|message| {
            UpdateOutcome {
                message,
                executable: None,
            }
        });
    }

    let url = app
        .asset_url
        .as_deref()
        .ok_or_else(|| "Check this application for updates first.".to_string())?;
    let name = app.asset_name.as_deref().unwrap_or("release-asset");
    let path = download_with_progress(url, name, |downloaded, total| {
        on_progress(Progress::Downloading { downloaded, total });
    })?;
    let outcome = install_asset_with_progress(&path, app, on_progress)?;
    on_progress(Progress::Verifying);
    Ok(UpdateOutcome {
        message: format!("Installed {}. {}", app.name, outcome.message),
        executable: outcome.executable,
    })
}

thread_local! {
    static ACTIVE_APP_LOG: RefCell<Option<String>> = const { RefCell::new(None) };
}

thread_local! {
    static ACTIVE_CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
    static ACTIVE_PASSWORD: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn set_active_password(password: Option<String>) {
    ACTIVE_PASSWORD.with(|active| {
        *active.borrow_mut() = password;
    });
}

fn clear_active_password() {
    ACTIVE_PASSWORD.with(|active| {
        *active.borrow_mut() = None;
    });
}

fn active_password() -> Option<String> {
    ACTIVE_PASSWORD.with(|active| active.borrow().clone())
}

fn set_active_cancel(cancel: Arc<AtomicBool>) {
    ACTIVE_CANCEL.with(|active| {
        *active.borrow_mut() = Some(cancel);
    });
}

fn clear_active_cancel() {
    ACTIVE_CANCEL.with(|active| {
        *active.borrow_mut() = None;
    });
}

fn cancellation_requested() -> bool {
    ACTIVE_CANCEL.with(|active| {
        active
            .borrow()
            .as_ref()
            .is_some_and(|cancel| cancel.load(Ordering::SeqCst))
    })
}

fn set_active_app_log(app_name: &str) {
    ACTIVE_APP_LOG.with(|active| {
        *active.borrow_mut() = Some(app_name.to_string());
    });
}

fn clear_active_app_log() {
    ACTIVE_APP_LOG.with(|active| {
        *active.borrow_mut() = None;
    });
}

/// Writes an event to the top-level Obtineo log and, when an install or uninstall
/// is active on this thread, to that application's log as well.
fn log_event(message: &str) {
    append_log(&catalog::log_path(), message);
    if let Some(app_name) = ACTIVE_APP_LOG.with(|active| active.borrow().clone()) {
        append_log(&catalog::log_path_for_app(&app_name), message);
    }
}

/// Writes an event to the top-level Obtineo log only.
pub fn log_top_level(message: &str) {
    append_log(&catalog::log_path(), message);
}

fn append_log(path: &Path, message: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let _ = writeln!(file, "[{timestamp}] {message}");
}

fn run_command(program: &str, arguments: &[&str], no_auto_update: bool) -> Result<Output, String> {
    run_command_with_input(program, arguments, no_auto_update, None, true)
}

fn run_command_quiet(
    program: &str,
    arguments: &[&str],
    no_auto_update: bool,
) -> Result<Output, String> {
    run_command_with_input(program, arguments, no_auto_update, None, false)
}

fn run_command_with_input(
    program: &str,
    arguments: &[&str],
    no_auto_update: bool,
    input: Option<String>,
    log_commands: bool,
) -> Result<Output, String> {
    if log_commands {
        log_event(&format!("Running {program} {}", arguments.join(" ")));
    }
    let mut command = Command::new(program);
    command.args(arguments);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    if no_auto_update {
        command.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if let Some(password) = input {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("Could not open {program} input."))?;
        writeln!(stdin, "{password}")
            .map_err(|error| format!("Could not send password to {program}: {error}"))?;
    }
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Could not capture {program} output."))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("Could not capture {program} errors."))?;
    let stdout_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .read_to_end(&mut bytes)
            .map(|_| bytes)
            .unwrap_or_default()
    });
    let stderr_reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr
            .read_to_end(&mut bytes)
            .map(|_| bytes)
            .unwrap_or_default()
    });

    loop {
        if cancellation_requested() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            if log_commands {
                log_event("Operation cancelled.");
            }
            return Err("Operation cancelled.".to_string());
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Could not wait for {program}: {error}"));
            }
        }
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    let output = Output {
        status,
        stdout,
        stderr,
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let error = if !stderr.is_empty() {
            format!("{program} failed: {stderr}")
        } else if !stdout.is_empty() {
            format!("{program} failed: {stdout}")
        } else {
            format!("{program} exited with {}.", output.status)
        };
        if log_commands {
            log_event(&error);
        }
        return Err(error);
    }
    if log_commands {
        log_event(&format!("{program} completed successfully."));
    }
    Ok(output)
}

fn download_with_progress<F>(url: &str, name: &str, mut on_progress: F) -> Result<PathBuf, String>
where
    F: FnMut(u64, Option<u64>),
{
    if cancellation_requested() {
        return Err("Update cancelled.".to_string());
    }
    let directory = catalog::download_dir();
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create {}: {error}", directory.display()))?;
    let safe_name: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let path = directory.join(if safe_name.is_empty() {
        "release-asset"
    } else {
        &safe_name
    });
    if let Ok(metadata) = fs::metadata(&path) {
        if metadata.is_file() && metadata.len() > 0 {
            if cached_download_is_valid(&path) {
                let size = metadata.len();
                on_progress(size, Some(size));
                log_event(&format!("Using cached download {}.", path.display()));
                return Ok(path);
            }
            log_event(&format!(
                "Discarding invalid cached download {}.",
                path.display()
            ));
            fs::remove_file(&path).map_err(|error| {
                format!("Could not remove invalid cache {}: {error}", path.display())
            })?;
        }
    }
    log_event(&format!("Downloading {url} to {}.", path.display()));
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", "obtineo/0.1")
        .call()
        .map_err(|error| format!("Could not download {url}: {error}"))?;
    let total = response
        .header("Content-Length")
        .and_then(|value| value.parse::<u64>().ok());
    on_progress(0, total);
    let mut reader = response.into_reader();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let partial_path = directory.join(format!(
        ".{safe_name}.{}.{nanos}.partial",
        std::process::id()
    ));
    let download_result = (|| {
        let mut file = File::create(&partial_path)
            .map_err(|error| format!("Could not create {}: {error}", partial_path.display()))?;
        let mut buffer = [0u8; 64 * 1024];
        let mut downloaded = 0u64;
        loop {
            if cancellation_requested() {
                return Err("Update cancelled.".to_string());
            }
            let count = reader
                .read(&mut buffer)
                .map_err(|error| format!("Could not download {url}: {error}"))?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])
                .map_err(|error| format!("Could not save {}: {error}", partial_path.display()))?;
            downloaded += count as u64;
            on_progress(downloaded, total);
        }
        if total.is_some_and(|expected| expected != downloaded) {
            return Err(format!(
                "Download was incomplete: received {downloaded} of {} bytes.",
                total.unwrap_or_default()
            ));
        }
        file.sync_all()
            .map_err(|error| format!("Could not flush {}: {error}", partial_path.display()))?;
        drop(file);
        fs::rename(&partial_path, &path)
            .map_err(|error| format!("Could not finalize download {}: {error}", path.display()))?;
        Ok(downloaded)
    })();
    let downloaded = match download_result {
        Ok(downloaded) => downloaded,
        Err(error) => {
            let _ = fs::remove_file(&partial_path);
            return Err(error);
        }
    };
    log_event(&format!(
        "Downloaded {} bytes to {}.",
        downloaded,
        path.display()
    ));
    Ok(path)
}

fn cached_download_is_valid(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !name.ends_with(".tar.gz") && !name.ends_with(".tgz") {
        return true;
    }
    Command::new("tar")
        .arg("-tzf")
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn install_asset_with_progress<F>(
    path: &Path,
    app: &TrackedApp,
    on_progress: &mut F,
) -> Result<UpdateOutcome, String>
where
    F: FnMut(Progress),
{
    if cancellation_requested() {
        return Err("Update cancelled.".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let is_archive =
        file_name.ends_with(".zip") || matches!(extension.as_str(), "tar" | "gz" | "tgz" | "xz");
    if !is_archive {
        on_progress(Progress::Installing);
    }
    log_event(&format!("Installing asset {}.", path.display()));

    if file_name.ends_with(".zip") {
        return install_archive(path, app, on_progress);
    }
    let without_executable = |message| UpdateOutcome {
        message,
        executable: None,
    };
    match extension.as_str() {
        "pkg" => install_pkg(path).map(without_executable),
        "dmg" => install_dmg(path).map(without_executable),
        "msi" => install_msi(path).map(without_executable),
        "appimage" => {
            install_binary_as(path, &format!("{}.AppImage", app.name)).map(|target| UpdateOutcome {
                message: format!("Installed executable at {}.", target.display()),
                executable: Some(target),
            })
        }
        "deb" => install_deb(path).map(without_executable),
        "rpm" => install_rpm(path).map(without_executable),
        "exe" => install_exe(path).map(without_executable),
        "tar" | "gz" | "tgz" | "xz" => install_archive(path, app, on_progress),
        _ => Err(format!("Unsupported installer asset: {file_name}")),
    }
}

#[cfg(target_os = "macos")]
fn install_dmg(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    let output = run_command(
        "hdiutil",
        &["attach", "-nobrowse", "-readonly", &path_string],
        false,
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mount = parse_dmg_mount_point(&stdout)
        .ok_or_else(|| "Could not determine the DMG mount point.".to_string())?;
    let result = (|| -> Result<String, String> {
        let bundle = find_app_bundle(Path::new(&mount))?;
        let target = install_app_bundle(&bundle)?;
        Ok(format!("Installed application at {}.", target.display()))
    })();
    let _ = run_command("hdiutil", &["detach", &mount, "-quiet"], false);
    result
}

fn parse_dmg_mount_point(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let path_start = line.find("/Volumes/")?;
        let mount = line[path_start..].trim();
        (!mount.is_empty()).then(|| mount.to_string())
    })
}

#[cfg(not(target_os = "macos"))]
fn install_dmg(_path: &Path) -> Result<String, String> {
    Err("DMG installation is only supported on macOS.".to_string())
}

fn run_privileged(program: &str, arguments: &[&str]) -> Result<Output, String> {
    let mut privileged_arguments = Vec::with_capacity(arguments.len() + 1);
    privileged_arguments.push(program);
    privileged_arguments.extend_from_slice(arguments);
    log_event("Requesting administrator privileges...");
    if let Some(password) = active_password() {
        let mut sudo_arguments = vec!["-S"];
        sudo_arguments.extend(privileged_arguments);
        run_command_with_input("sudo", &sudo_arguments, false, Some(password), true)
    } else {
        run_command("sudo", &privileged_arguments, false)
    }
}

#[cfg(target_os = "macos")]
fn install_pkg(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    run_privileged("installer", &["-pkg", &path_string, "-target", "/"])?;
    Ok(format!("Installed package {path_string}."))
}

#[cfg(not(target_os = "macos"))]
fn install_pkg(_path: &Path) -> Result<String, String> {
    Err("PKG installation is only supported on macOS.".to_string())
}

#[cfg(target_os = "windows")]
fn install_msi(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    run_command("msiexec", &["/i", &path_string, "/qn"], false)?;
    Ok(format!("Installed package {path_string}."))
}

#[cfg(not(target_os = "windows"))]
fn install_msi(_path: &Path) -> Result<String, String> {
    Err("MSI installation is only supported on Windows.".to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn install_deb(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    run_privileged("dpkg", &["-i", &path_string])?;
    Ok(format!("Installed package {path_string}."))
}

#[cfg(any(target_os = "macos", windows))]
fn install_deb(_path: &Path) -> Result<String, String> {
    Err("DEB installation is only supported on Linux.".to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn install_rpm(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    run_privileged("rpm", &["-Uvh", &path_string])?;
    Ok(format!("Installed package {path_string}."))
}

#[cfg(any(target_os = "macos", windows))]
fn install_rpm(_path: &Path) -> Result<String, String> {
    Err("RPM installation is only supported on Linux.".to_string())
}

#[cfg(target_os = "windows")]
fn install_exe(path: &Path) -> Result<String, String> {
    let path_string = path.to_string_lossy().to_string();
    run_command(&path_string, &["/S"], false)?;
    Ok(format!("Ran installer {path_string}."))
}

#[cfg(not(target_os = "windows"))]
fn install_exe(_path: &Path) -> Result<String, String> {
    Err("EXE installation is only supported on Windows.".to_string())
}

fn install_archive<F>(
    path: &Path,
    app: &TrackedApp,
    on_progress: &mut F,
) -> Result<UpdateOutcome, String>
where
    F: FnMut(Progress),
{
    let directory = extraction_dir()?;
    on_progress(Progress::Extracting);
    log_event(&format!(
        "Extracting {} to {}.",
        path.display(),
        directory.display()
    ));
    extract_archive(path, &directory)?;
    if cancellation_requested() {
        return Err("Update cancelled.".to_string());
    }
    on_progress(Progress::Installing);
    if let Ok(bundle) = find_app_bundle(&directory) {
        let target = install_app_bundle(&bundle)?;
        return Ok(UpdateOutcome {
            message: format!("Installed application at {}.", target.display()),
            executable: None,
        });
    }
    let binary = find_binary(&directory, app)?;
    let target = install_binary(&binary, app)?;
    Ok(UpdateOutcome {
        message: format!("Installed executable at {}.", target.display()),
        executable: Some(target),
    })
}

fn extraction_dir() -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let directory = catalog::download_dir()
        .join("extract")
        .join(format!("{}-{nanos}", std::process::id()));
    fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create {}: {error}", directory.display()))?;
    Ok(directory)
}

fn extract_archive(path: &Path, directory: &Path) -> Result<(), String> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let path_string = path.to_string_lossy().to_string();
    let directory_string = directory.to_string_lossy().to_string();
    log_event(&format!(
        "Extracting {} to {}.",
        path.display(),
        directory.display()
    ));
    if file_name.ends_with(".zip") {
        #[cfg(target_os = "windows")]
        {
            let script = format!(
                "Expand-Archive -LiteralPath '{path_string}' -DestinationPath '{directory_string}' -Force"
            );
            run_command("powershell", &["-NoProfile", "-Command", &script], false)?;
        }
        #[cfg(not(target_os = "windows"))]
        {
            run_command(
                "unzip",
                &["-q", &path_string, "-d", &directory_string],
                false,
            )?;
        }
    } else if file_name.ends_with(".tar.xz") {
        run_command(
            "tar",
            &["-xJf", &path_string, "-C", &directory_string],
            false,
        )?;
    } else if file_name.ends_with(".tar.gz") || file_name.ends_with(".tgz") {
        run_command(
            "tar",
            &["-xzf", &path_string, "-C", &directory_string],
            false,
        )?;
    } else {
        run_command(
            "tar",
            &["-xf", &path_string, "-C", &directory_string],
            false,
        )?;
    }
    log_event("Extraction completed.");
    Ok(())
}

fn find_app_bundle(root: &Path) -> Result<PathBuf, String> {
    for entry in fs::read_dir(root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if !entry
            .file_type()
            .map_err(|error| error.to_string())?
            .is_dir()
        {
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) == Some("app") {
            return Ok(path);
        }
        if let Ok(bundle) = find_app_bundle(&path) {
            return Ok(bundle);
        }
    }
    Err("No application bundle found in archive.".to_string())
}

fn find_binary(root: &Path, app: &TrackedApp) -> Result<PathBuf, String> {
    let mut files = Vec::new();
    collect_files(root, &mut files)?;
    let expected = app.executable.as_deref().unwrap_or(&app.name);
    files
        .iter()
        .find(|path| path.file_name().and_then(|name| name.to_str()) == Some(expected))
        .or_else(|| {
            files.iter().find(|path| {
                path.file_name().and_then(|name| name.to_str()) == Some(app.name.as_str())
            })
        })
        .or_else(|| files.iter().find(|path| is_executable_file(path)))
        .cloned()
        .ok_or_else(|| "No executable found in archive.".to_string())
}

fn collect_files(root: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            collect_files(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.extension().and_then(|extension| extension.to_str()) == Some("exe")
    }
}

fn install_app_bundle(bundle: &Path) -> Result<PathBuf, String> {
    let file_name = bundle
        .file_name()
        .ok_or_else(|| "Application bundle has no name.".to_string())?;
    let home_target = home_dir().join("Applications").join(file_name);
    #[cfg(target_os = "macos")]
    let targets = vec![PathBuf::from("/Applications").join(file_name), home_target];
    #[cfg(not(target_os = "macos"))]
    let targets = vec![home_target];

    let mut last_error = None;
    for target in targets {
        match replace_directory(bundle, &target) {
            Ok(()) => return Ok(target),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| "Could not install application bundle.".to_string()))
}

fn replace_directory(source: &Path, target: &Path) -> Result<(), String> {
    if target.exists() {
        fs::remove_dir_all(target)
            .map_err(|error| format!("Could not replace {}: {error}", target.display()))?;
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    copy_directory(source, target)
}

fn copy_directory(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("Could not create {}: {error}", destination.display()))?;
    for entry in fs::read_dir(source).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if file_type.is_dir() {
            copy_directory(&source_path, &destination_path)?;
        } else if file_type.is_file() {
            fs::copy(&source_path, &destination_path).map_err(|error| error.to_string())?;
        } else if file_type.is_symlink() {
            let linked = source_path
                .canonicalize()
                .map_err(|error| error.to_string())?;
            if linked.is_dir() {
                copy_directory(&linked, &destination_path)?;
            } else {
                fs::copy(&linked, &destination_path).map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(())
}

fn install_binary_as(path: &Path, file_name: &str) -> Result<PathBuf, String> {
    let target = user_bin_dir().join(file_name);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let staged = target.with_file_name(format!(".{file_name}.{}.{nanos}.tmp", std::process::id()));
    let result = (|| {
        fs::copy(path, &staged)
            .map_err(|error| format!("Could not install {}: {error}", target.display()))?;
        make_executable(&staged)?;
        stage_and_replace(&staged, &target)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result?;
    Ok(target)
}

fn previous_binary_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(".previous");
    target.with_file_name(name)
}

#[cfg(unix)]
fn keep_previous_binary(target: &Path) {
    let previous = previous_binary_path(target);
    let _ = fs::remove_file(&previous);
    let _ = fs::hard_link(target, previous);
}

#[cfg(unix)]
fn stage_and_replace(staged: &Path, target: &Path) -> Result<(), String> {
    keep_previous_binary(target);
    // On Unix, renaming over the running executable is safe: the process keeps
    // its old inode while every new invocation uses the staged binary.
    fs::rename(staged, target).map_err(|error| {
        let _ = fs::remove_file(staged);
        format!(
            "Could not replace installed binary {}: {error}",
            target.display()
        )
    })
}

#[cfg(not(unix))]
fn stage_and_replace(staged: &Path, target: &Path) -> Result<(), String> {
    let previous = previous_binary_path(target);
    let _ = fs::remove_file(&previous);
    if target.exists() {
        fs::rename(target, &previous).map_err(|error| {
            let _ = fs::remove_file(staged);
            format!("Could not move running binary aside: {error}")
        })?;
    }
    if let Err(error) = fs::rename(staged, target) {
        let _ = fs::rename(&previous, target);
        let _ = fs::remove_file(staged);
        return Err(format!("Could not put new binary in place: {error}"));
    }
    Ok(())
}

fn install_binary(path: &Path, app: &TrackedApp) -> Result<PathBuf, String> {
    let file_name = app.executable.as_deref().unwrap_or(&app.name);
    install_binary_as(path, file_name)
}

pub fn is_self_update(app: &TrackedApp) -> bool {
    let Ok(current_executable) = std::env::current_exe() else {
        return false;
    };
    app_executable_matches(app, &current_executable)
}

fn app_executable_matches(app: &TrackedApp, current_executable: &Path) -> bool {
    let app_executable = app.executable.as_deref().unwrap_or(&app.name);
    let Some(app_name) = Path::new(app_executable)
        .file_stem()
        .and_then(|name| name.to_str())
    else {
        return false;
    };
    current_executable
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(app_name))
}

fn make_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)
            .map_err(|error| error.to_string())?
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn user_bin_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Programs")
        .join("obtineo")
        .join("bin")
}

#[cfg(not(target_os = "windows"))]
fn user_bin_dir() -> PathBuf {
    home_dir().join(".local").join("bin")
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "obtineo-actions-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }

    struct HomeGuard(Option<std::ffi::OsString>);

    impl HomeGuard {
        fn set(path: &Path) -> Self {
            let previous = std::env::var_os("HOME");
            std::env::set_var("HOME", path);
            Self(previous)
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
        }
    }

    struct PathGuard(Option<std::ffi::OsString>);

    impl PathGuard {
        fn set(paths: &std::ffi::OsStr) -> Self {
            let previous = std::env::var_os("PATH");
            std::env::set_var("PATH", paths);
            Self(previous)
        }
    }

    impl Drop for PathGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
        }
    }

    #[test]
    fn log_entries_use_local_timestamps() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "obtineo-local-log-test-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("obtineo.log");

        append_log(&path, "test event");

        let content = fs::read_to_string(&path).unwrap();
        let timestamp = content
            .strip_prefix('[')
            .and_then(|line| line.split_once(']'))
            .map(|(timestamp, _)| timestamp)
            .unwrap();
        let parsed = chrono::NaiveDateTime::parse_from_str(timestamp, "%Y-%m-%d %H:%M:%S")
            .expect("log timestamp should be a local date and time");
        let now = chrono::Local::now().naive_local();
        assert!((now - parsed).num_seconds().abs() <= 5);
        assert!(content.ends_with("] test event\n"));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn parses_common_cli_version_output() {
        assert_eq!(
            parse_version_output("fish, version 3.7.0"),
            Some("3.7.0".to_string())
        );
        assert_eq!(parse_version_output("tmux 3.4"), Some("3.4".to_string()));
        assert_eq!(
            parse_version_output("myapp -v 1.2.3"),
            Some("1.2.3".to_string())
        );
        assert_eq!(
            parse_version_output(
                "blood 0.0.26\n━━━━━────────────────\ncompiler  #26b18274\nstore     #33f2e756\nhost      aarch64-apple-darwin"
            ),
            Some("0.0.26".to_string())
        );
        assert_eq!(parse_version_output("blood #33f2e756"), None);
    }

    #[test]
    fn parses_homebrew_json_v2_formula_and_cask_versions() {
        let formula = serde_json::json!({
            "formulae": [{"versions": {"stable": "0.2.9"}}],
            "casks": []
        });
        let cask = serde_json::json!({
            "formulae": [],
            "casks": [{"version": "1.4.2"}]
        });
        assert_eq!(homebrew_latest_version(&formula), Some("0.2.9".to_string()));
        assert_eq!(homebrew_latest_version(&cask), Some("1.4.2".to_string()));
    }

    #[test]
    fn parses_apk_search_version_without_treating_license_as_version() {
        let output = "fish-4.8.1-r1 - user-friendly command line shell (GPL-2.0-only)\n";
        assert_eq!(
            parse_apk_package_version(output, "fish"),
            Some("4.8.1-r1".to_string())
        );
        assert_eq!(parse_apk_package_version("fish-dev-4.8.1-r1", "fish"), None);
        assert_eq!(parse_apk_package_version("GPL-2.0-only", "fish"), None);
    }

    #[test]
    fn parses_dmg_mount_point_at_end_of_hdiutil_device_line() {
        let output = "/dev/disk4s1\tApple_HFS\t/Volumes/Fovelle\n";
        assert_eq!(
            parse_dmg_mount_point(output).as_deref(),
            Some("/Volumes/Fovelle")
        );
    }

    #[test]
    fn preserves_spaces_in_dmg_mount_point() {
        let output = "/dev/disk4s1 Apple_HFS /Volumes/Fovelle Installer\n";
        assert_eq!(
            parse_dmg_mount_point(output).as_deref(),
            Some("/Volumes/Fovelle Installer")
        );
    }

    #[test]
    fn rejects_hdiutil_output_without_a_volume_mount_point() {
        assert_eq!(parse_dmg_mount_point("/dev/disk4s1 Apple_HFS\n"), None);
    }

    #[test]
    fn recognizes_updates_to_the_running_executable() {
        let mut app = TrackedApp::new(
            "obtineo".to_string(),
            "https://github.com/danielb2/obtineo".to_string(),
            None,
        );
        app.executable = Some("obtineo".to_string());
        assert!(app_executable_matches(
            &app,
            Path::new("/home/user/.local/bin/obtineo")
        ));

        app.executable = Some("fish".to_string());
        assert!(!app_executable_matches(
            &app,
            Path::new("/home/user/.local/bin/obtineo")
        ));
    }

    #[test]
    fn mise_current_uses_active_version_and_compares_v_prefixes() {
        let output = "lazydocker 0.25.0 (pruned in 24h)\nlazydocker 0.25.2 ~/.config/mise/config.toml 0.25.2";
        assert_eq!(
            parse_mise_current_version(output),
            Some("0.25.2".to_string())
        );
        assert!(package_versions_match("0.25.2", "v0.25.2"));
        assert!(!package_versions_match("0.25.0", "0.25.2"));
    }

    #[test]
    fn saved_mise_manager_is_first_and_matching_cached_latest_is_reused() {
        let mut app = TrackedApp::new(
            "lazydocker".to_string(),
            "https://github.com/jesseduffield/lazydocker".to_string(),
            None,
        );
        app.installation_method = Some("mise".to_string());
        app.preferred_installation_method = Some("mise".to_string());
        assert_eq!(package_managers_for_app(&app)[0], PackageManager::Mise);

        app.latest_version = Some("v0.25.2".to_string());
        app.package_latest_version = Some("0.25.2".to_string());
        assert_eq!(cached_package_latest(&app), Some("0.25.2".to_string()));
        app.package_latest_version = Some("0.25.1".to_string());
        assert_eq!(cached_package_latest(&app), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn normalizes_installed_app_names() {
        assert_eq!(normalize_app_name(" Joplin "), "joplin");
        assert_eq!(normalize_app_name("Joplin.app"), "joplinapp");
    }

    fn assert_update_command(
        manager: PackageManager,
        expected_program: &str,
        expected_args: &[&str],
        expected_privileged: bool,
    ) {
        let (program, args, privileged) = package_update_command(manager, "fish");
        assert_eq!(program, expected_program);
        assert_eq!(
            args,
            expected_args
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
        );
        assert_eq!(privileged, expected_privileged);
    }

    #[test]
    fn package_managers_use_native_update_commands() {
        assert_update_command(
            PackageManager::Homebrew,
            "brew",
            &["upgrade", "fish"],
            false,
        );
        assert_update_command(
            PackageManager::Apt,
            "apt-get",
            &["install", "--only-upgrade", "-y", "fish"],
            true,
        );
        assert_update_command(
            PackageManager::Apk,
            "apk",
            &["add", "--upgrade", "fish"],
            true,
        );
        assert_update_command(
            PackageManager::Mise,
            "mise",
            &["upgrade", "--bump", "fish"],
            false,
        );
        assert_update_command(
            PackageManager::Asdf,
            "asdf",
            &["install", "fish", "latest"],
            false,
        );
        assert_update_command(
            PackageManager::Pacman,
            "pacman",
            &["-S", "--noconfirm", "fish"],
            true,
        );
        assert_update_command(PackageManager::Dnf, "dnf", &["upgrade", "-y", "fish"], true);
        assert_update_command(PackageManager::Nix, "nix-env", &["-u", "fish"], false);
        assert_update_command(
            PackageManager::Winget,
            "winget",
            &["upgrade", "--id", "fish", "--exact", "--silent"],
            false,
        );
        assert_update_command(
            PackageManager::Choco,
            "choco",
            &["upgrade", "fish", "-y"],
            false,
        );
    }

    #[test]
    fn missing_homebrew_package_uses_install_instead_of_upgrade() {
        let installation = PackageInstallation {
            manager: PackageManager::Homebrew,
            name: "obscura".to_string(),
            version: None,
            latest_version: None,
            install: true,
        };
        let (program, args, privileged) = package_operation_command(&installation);
        assert_eq!(program, "brew");
        assert_eq!(args, vec!["install".to_string(), "obscura".to_string()]);
        assert!(!privileged);

        let update = PackageInstallation {
            install: false,
            ..installation
        };
        let (_, args, _) = package_operation_command(&update);
        assert_eq!(args, vec!["upgrade".to_string(), "obscura".to_string()]);
    }

    #[test]
    fn fresh_mise_install_uses_latest_and_activates_the_tool() {
        let (program, args, privileged) = package_install_command(PackageManager::Mise, "fish");
        assert_eq!(program, "mise");
        assert_eq!(args, vec!["use".to_string(), "fish@latest".to_string()]);
        assert!(!privileged);
    }

    #[test]
    fn package_managers_use_native_uninstall_commands() {
        let expected: &[(PackageManager, &str, &[&str], bool)] = &[
            (
                PackageManager::Homebrew,
                "brew",
                &["uninstall", "fish"],
                false,
            ),
            (
                PackageManager::Apt,
                "apt-get",
                &["remove", "-y", "fish"],
                true,
            ),
            (PackageManager::Apk, "apk", &["del", "fish"], true),
            (PackageManager::Mise, "mise", &["uninstall", "fish"], false),
            (
                PackageManager::Asdf,
                "asdf",
                &["uninstall", "fish", "3.7.0"],
                false,
            ),
            (
                PackageManager::Pacman,
                "pacman",
                &["-R", "--noconfirm", "fish"],
                true,
            ),
            (PackageManager::Dnf, "dnf", &["remove", "-y", "fish"], true),
            (PackageManager::Nix, "nix-env", &["-e", "fish"], false),
            (
                PackageManager::Winget,
                "winget",
                &["uninstall", "--id", "fish", "--exact", "--silent"],
                false,
            ),
            (
                PackageManager::Choco,
                "choco",
                &["uninstall", "fish", "-y"],
                false,
            ),
        ];
        for (manager, program, args, privileged) in expected {
            let (actual_program, actual_args, actual_privileged) =
                package_uninstall_command(*manager, "fish", Some("3.7.0")).unwrap();
            assert_eq!(actual_program, *program);
            assert_eq!(
                actual_args,
                args.iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>()
            );
            assert_eq!(actual_privileged, *privileged);
        }
    }

    #[test]
    fn uninstall_uses_detected_package_manager_root_requirement() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            None,
        );
        for method in ["apt", "apk", "pacman", "dnf"] {
            app.installation_method = Some(method.to_string());
            assert!(
                uninstall_requires_root(&app),
                "{method} should require root"
            );
        }
        for method in ["Homebrew", "mise", "asdf", "GitHub release asset"] {
            app.installation_method = Some(method.to_string());
            assert!(
                !uninstall_requires_root(&app),
                "{method} should not require root"
            );
        }
        app.asset_name = Some("repo.pkg".to_string());
        assert!(uninstall_requires_root(&app));
        app.asset_name = Some("repo.dmg".to_string());
        assert!(!uninstall_requires_root(&app));
        assert!(!update_requires_root(&app));
        app.asset_name = Some("repo.app.zip".to_string());
        assert!(!uninstall_requires_root(&app));
        assert!(!update_requires_root(&app));
    }

    #[test]
    fn removes_user_owned_app_bundle_without_privilege() {
        let directory = scratch_dir("user-app-bundle");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("Contents"), "app").unwrap();

        remove_installed_directory(&directory).unwrap();

        assert!(!directory.exists());
    }

    #[test]
    fn package_detection_covers_homebrew_cask_and_version_managers() {
        let homebrew = package_detect_commands(PackageManager::Homebrew, "joplin");
        assert_eq!(homebrew.len(), 2);
        assert!(homebrew.iter().any(|(_, args)| {
            args == &[
                "list".to_string(),
                "--cask".to_string(),
                "--versions".to_string(),
                "joplin".to_string(),
            ]
        }));
        assert_eq!(
            package_detect_commands(PackageManager::Apt, "fish")[0].0,
            "dpkg-query"
        );
        assert_eq!(
            package_detect_commands(PackageManager::Apk, "fish")[0].0,
            "apk"
        );
        assert_eq!(
            package_detect_commands(PackageManager::Mise, "fish")[0].1,
            ["current", "fish"]
        );
        assert_eq!(
            package_detect_commands(PackageManager::Asdf, "fish")[0].1,
            ["list", "fish"]
        );
    }

    #[test]
    fn package_names_include_executable_repository_and_lowercase_variants() {
        let mut app = TrackedApp::new(
            "Fish-Shell".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            None,
        );
        app.executable = Some("fish".to_string());
        let names = package_names(&app);
        assert!(names.contains(&"fish".to_string()));
        assert!(names.contains(&"Fish-Shell".to_string()));
        assert!(names.contains(&"fish-shell".to_string()));
    }

    #[test]
    fn installation_method_normalization_and_package_override_are_scoped() {
        assert_eq!(normalize_installation_method(" auto ").unwrap(), None);
        assert_eq!(
            normalize_installation_method("github").unwrap(),
            Some("GitHub release asset".to_string())
        );
        assert_eq!(
            normalize_installation_method("homebrew").unwrap(),
            Some("Homebrew".to_string())
        );
        assert!(normalize_installation_method("not-a-manager").is_err());

        let mut app = TrackedApp::new(
            "fish-shell".to_string(),
            "https://github.com/fish-shell/fish-shell".to_string(),
            None,
        );
        app.executable = Some("fish-shell".to_string());
        app.preferred_installation_method = Some("Homebrew".to_string());
        app.package_name = Some("fish".to_string());
        assert_eq!(
            package_names_for_manager(&app, PackageManager::Homebrew),
            vec!["fish".to_string()]
        );
        assert!(package_names_for_manager(&app, PackageManager::Mise)
            .contains(&"fish-shell".to_string()));
        assert_eq!(
            package_managers_for_app(&app),
            vec![PackageManager::Homebrew]
        );

        app.preferred_installation_method = Some("GitHub release asset".to_string());
        assert!(package_managers_for_app(&app).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn apk_installation_path_comes_from_apk_not_path_executable() {
        let _env_guard = crate::catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = scratch_dir("apk-install-path");
        let apk_bin = directory.join("apk-bin");
        let path_bin = directory.join("path-bin");
        fs::create_dir_all(&apk_bin).unwrap();
        fs::create_dir_all(&path_bin).unwrap();
        let apk = apk_bin.join("apk");
        fs::write(
            &apk,
            "#!/bin/sh\ncase \"$*\" in\n  \"info -L fish\") printf '/usr/bin/fish\\n/etc/fish/config.fish\\n' ;;\nesac\n",
        )
        .unwrap();
        make_executable(&apk).unwrap();
        let path_fish = path_bin.join("fish");
        fs::write(&path_fish, "#!/bin/sh\nprintf 'fish, version 4.10.0\\n'\n").unwrap();
        make_executable(&path_fish).unwrap();
        let paths = std::env::join_paths([
            &apk_bin,
            &path_bin,
            Path::new("/usr/bin"),
            Path::new("/bin"),
        ])
        .unwrap();
        let _paths = PathGuard::set(&paths);

        let package_path = detect_package_install_path(PackageManager::Apk, "fish", Some("fish"));
        let executable_path = detect_executable_path(&TrackedApp {
            executable: Some("fish".to_string()),
            ..TrackedApp::new(
                "fish-shell".to_string(),
                "https://github.com/fish-shell/fish-shell".to_string(),
                None,
            )
        });

        assert_eq!(package_path.as_deref(), Some("/usr/bin/fish"));
        assert_eq!(
            executable_path.as_deref(),
            Some(path_fish.to_str().unwrap())
        );
        fs::remove_dir_all(directory).ok();
    }

    #[cfg(unix)]
    #[test]
    fn path_detection_skips_missing_and_non_executable_managers() {
        let directory = scratch_dir("package-path");
        fs::create_dir_all(&directory).unwrap();
        let paths = directory.as_os_str();
        assert!(available_package_managers_from(paths).is_empty());

        let brew = directory.join("brew");
        fs::write(&brew, "#!/bin/sh\nprintf 'fish 4.9.0\\n'\n").unwrap();
        assert!(!executable_in_path_from("brew", paths));
        assert!(available_package_managers_from(paths).is_empty());
        make_executable(&brew).unwrap();
        assert_eq!(
            available_package_managers_from(paths),
            vec![PackageManager::Homebrew]
        );
        assert!(!executable_in_path_from("mise", paths));
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn root_requirement_uses_detected_package_manager() {
        let mut app = TrackedApp::new(
            "repo".to_string(),
            "https://github.com/owner/repo".to_string(),
            None,
        );
        for method in ["apt", "apk", "pacman", "dnf"] {
            app.installation_method = Some(method.to_string());
            assert!(update_requires_root(&app), "{method} should require root");
        }
        for method in ["Homebrew", "mise", "asdf", "GitHub release asset"] {
            app.installation_method = Some(method.to_string());
            assert!(
                !update_requires_root(&app),
                "{method} should not require root"
            );
        }
        app.installation_method = Some("GitHub release asset".to_string());
        for asset in ["repo.pkg", "repo.deb", "repo.rpm"] {
            app.asset_name = Some(asset.to_string());
            assert!(update_requires_root(&app), "{asset} should require root");
        }
        app.asset_name = Some("repo.dmg".to_string());
        assert!(!update_requires_root(&app));
        app.asset_name = Some("repo.app.zip".to_string());
        assert!(!update_requires_root(&app));
        app.asset_name = Some("repo.tar.gz".to_string());
        assert!(!update_requires_root(&app));
    }

    #[test]
    fn staged_replace_keeps_the_previous_binary() {
        let directory = scratch_dir("staged-replace");
        fs::create_dir_all(&directory).unwrap();
        let target = directory.join("obtineo");
        let staged = directory.join(".obtineo.tmp");
        let previous = previous_binary_path(&target);
        fs::write(&target, "old binary").unwrap();
        fs::write(&staged, "new binary").unwrap();

        stage_and_replace(&staged, &target).unwrap();

        assert_eq!(fs::read_to_string(&target).unwrap(), "new binary");
        assert_eq!(fs::read_to_string(&previous).unwrap(), "old binary");
        assert!(!staged.exists());
        fs::remove_dir_all(directory).ok();
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_as_replaces_a_running_target() {
        let _env_guard = crate::catalog::STORAGE_ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let directory = scratch_dir("running-target");
        let home = directory.join("home");
        let bin = home.join(".local").join("bin");
        fs::create_dir_all(&bin).unwrap();
        let _home = HomeGuard::set(&home);
        let target = bin.join("obtineo");
        let old_script = "#!/bin/sh\nwhile :; do sleep 1; done\n";
        fs::write(&target, old_script).unwrap();
        make_executable(&target).unwrap();
        let mut child = Command::new(&target).spawn().unwrap();
        thread::sleep(Duration::from_millis(100));

        let source = directory.join("updated-obtineo");
        let new_script = "#!/bin/sh\necho updated\n";
        fs::write(&source, new_script).unwrap();
        let result = install_binary_as(&source, "obtineo");
        let _ = child.kill();
        let _ = child.wait();

        assert!(
            result.is_ok(),
            "running target replacement failed: {result:?}"
        );
        assert_eq!(result.unwrap(), target);
        assert_eq!(fs::read_to_string(&target).unwrap(), new_script);
        assert_eq!(
            fs::read_to_string(previous_binary_path(&target)).unwrap(),
            old_script
        );
        fs::remove_dir_all(directory).ok();
    }

    #[test]
    fn cancelled_download_returns_an_error() {
        let cancel = Arc::new(AtomicBool::new(true));
        set_active_cancel(cancel);
        let result = download_with_progress("https://example.com/app.zip", "app.zip", |_, _| {});
        clear_active_cancel();
        assert!(result.is_err());
    }

    #[test]
    fn invalid_cached_gzip_archive_is_not_reused() {
        let directory = scratch_dir("invalid-gzip-cache");
        fs::create_dir_all(&directory).unwrap();
        let archive = directory.join("obscura-aarch64-macos.tar.gz");
        fs::write(&archive, b"\x1f\x8b\x08truncated").unwrap();

        assert!(!cached_download_is_valid(&archive));

        fs::remove_dir_all(directory).ok();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_version_from_installed_app_plist() {
        let directory =
            std::env::temp_dir().join(format!("obtineo-plist-test-{}", std::process::id()));
        let bundle = directory.join("Joplin.app");
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(
            bundle.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleShortVersionString</key><string>3.4.5</string>
</dict></plist>"#,
        )
        .unwrap();
        assert_eq!(read_app_version(&bundle).as_deref(), Some("3.4.5"));
        fs::remove_dir_all(directory).ok();
    }
}

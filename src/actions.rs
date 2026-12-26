use crate::catalog;
use crate::model::{AppSource, TrackedApp};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub fn detect_installed_version(app: &TrackedApp) -> Result<Option<String>, String> {
    if let Some(executable) = app.executable.as_deref() {
        let version_flag = if app.version_flag.is_empty() {
            "-v"
        } else {
            app.version_flag.as_str()
        };
        let output = run_command(executable, &[version_flag], false)?;
        return Ok(parse_version_output(&String::from_utf8_lossy(
            &output.stdout,
        )));
    }

    // Older catalogs used Homebrew sources without an executable setting.
    let (name, cask) = match &app.source {
        AppSource::HomebrewFormula { name } => (name, false),
        AppSource::HomebrewCask { name } => (name, true),
        AppSource::Repository { .. } => return Ok(None),
    };
    let mut arguments = vec!["list", "--versions"];
    if cask {
        arguments.push("--cask");
    }
    arguments.push(name);
    let output = run_command("brew", &arguments, true)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        if fields.next() == Some(name.as_str()) {
            if let Some(version) = fields.next() {
                return Ok(Some(version.to_string()));
            }
        }
    }
    Ok(None)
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
    if cleaned.chars().any(|character| character.is_ascii_digit()) {
        Some(cleaned.to_string())
    } else {
        None
    }
}

pub fn perform_update(app: &TrackedApp) -> Result<String, String> {
    match &app.source {
        AppSource::HomebrewFormula { name } | AppSource::HomebrewCask { name } => {
            let action = if app.effective_installed_version().is_some() {
                "upgrade"
            } else {
                "install"
            };
            run_command("brew", &[action, name], true)?;
            Ok(format!("{name} {action} completed."))
        }
        AppSource::Repository { .. } => {
            let url = app
                .asset_url
                .as_deref()
                .ok_or_else(|| "Check this application for updates first.".to_string())?;
            let name = app.asset_name.as_deref().unwrap_or("release-asset");
            let path = download(url, name)?;
            open_path(&path)?;
            Ok(format!("Downloaded and opened {}.", path.display()))
        }
    }
}

fn run_command(program: &str, arguments: &[&str], no_auto_update: bool) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(arguments);
    if no_auto_update {
        command.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    }
    let output = command
        .output()
        .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("{program} exited with {}.", output.status)
        } else {
            format!("{program} failed: {stderr}")
        });
    }
    Ok(output)
}

fn download(url: &str, name: &str) -> Result<PathBuf, String> {
    let directory = catalog::download_dir();
    std::fs::create_dir_all(&directory)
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
    let response = ureq::get(url)
        .set("User-Agent", "obtineo/0.1")
        .call()
        .map_err(|error| format!("Could not download {url}: {error}"))?;
    let mut reader = response.into_reader();
    let mut file = File::create(&path)
        .map_err(|error| format!("Could not create {}: {error}", path.display()))?;
    std::io::copy(&mut reader, &mut file)
        .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
    Ok(path)
}

#[cfg(target_os = "macos")]
fn open_path(path: &Path) -> Result<(), String> {
    let path = path.to_string_lossy().to_string();
    run_command("open", &[&path], false).map(|_| ())
}

#[cfg(target_os = "windows")]
fn open_path(path: &Path) -> Result<(), String> {
    let path = path.to_string_lossy().to_string();
    run_command("cmd", &["/c", "start", "", &path], false).map(|_| ())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_path(path: &Path) -> Result<(), String> {
    let path = path.to_string_lossy().to_string();
    run_command("xdg-open", &[&path], false).map(|_| ())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", unix)))]
fn open_path(_path: &Path) -> Result<(), String> {
    Err("Opening downloaded files is not supported on this platform.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }
}

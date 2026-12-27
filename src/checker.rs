use crate::model::{AppSource, TrackedApp};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub struct CheckResult {
    pub latest_version: String,
    pub latest_release_date: Option<String>,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
    pub release_notes: Option<String>,
}

pub fn check_app(app: &TrackedApp) -> Result<CheckResult, String> {
    match &app.source {
        AppSource::Repository { url } => check_repository(url),
        AppSource::HomebrewFormula { name } => check_homebrew(name, false),
        AppSource::HomebrewCask { name } => check_homebrew(name, true),
    }
}

fn check_repository(repository_url: &str) -> Result<CheckResult, String> {
    let (owner, repository) = parse_github_repository(repository_url)?;
    let base_url = format!("https://api.github.com/repos/{owner}/{repository}");

    if let Ok(release) = get_json(&format!("{base_url}/releases/latest")) {
        if let Some(latest_version) = release_version(&release) {
            let (asset_url, asset_name) = select_asset(&release)
                .map(|(url, name)| (Some(url), Some(name)))
                .unwrap_or((None, None));
            return Ok(CheckResult {
                latest_version,
                latest_release_date: release_date(&release),
                asset_url,
                asset_name,
                release_notes: release_notes(&release),
            });
        }
    }

    if let Ok(tags) = get_json(&format!("{base_url}/tags?per_page=1")) {
        if let Some(latest_version) = first_tag(&tags) {
            return Ok(CheckResult {
                latest_version,
                latest_release_date: None,
                asset_url: None,
                asset_name: None,
                release_notes: None,
            });
        }
    }

    let commits = get_json(&format!("{base_url}/commits?per_page=1"))?;
    let latest_version = commits
        .as_array()
        .and_then(|commits| commits.first())
        .and_then(|commit| commit.get("sha"))
        .and_then(Value::as_str)
        .map(|sha| sha.chars().take(12).collect::<String>())
        .ok_or_else(|| "The repository has no releases, tags, or commits.".to_string())?;
    Ok(CheckResult {
        latest_version,
        latest_release_date: None,
        asset_url: None,
        asset_name: None,
        release_notes: None,
    })
}

fn parse_github_repository(repository_url: &str) -> Result<(String, String), String> {
    let parsed =
        Url::parse(repository_url).map_err(|_| "The repository URL is not valid.".to_string())?;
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
        return Err("The repository URL has no owner or repository.".to_string());
    }
    let repository = segments[1].trim_end_matches(".git");
    if repository.is_empty() {
        return Err("The repository URL has no repository name.".to_string());
    }
    Ok((segments[0].to_string(), repository.to_string()))
}

fn release_version(release: &Value) -> Option<String> {
    release
        .get("tag_name")
        .or_else(|| release.get("name"))
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

fn release_notes(release: &Value) -> Option<String> {
    release
        .get("body")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn release_date(release: &Value) -> Option<String> {
    ["published_at", "created_at"]
        .iter()
        .find_map(|key| release.get(*key).and_then(Value::as_str))
        .filter(|date| !date.is_empty())
        .map(str::to_string)
}

fn first_tag(tags: &Value) -> Option<String> {
    tags.as_array()?
        .first()?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

fn check_homebrew(name: &str, cask: bool) -> Result<CheckResult, String> {
    let kind = if cask { "cask" } else { "formula" };
    let encoded: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    let api_url = format!("https://formulae.brew.sh/api/{kind}/{encoded}.json");
    let metadata = get_json(&api_url)?;
    let latest_version = homebrew_version(&metadata)
        .ok_or_else(|| format!("Homebrew metadata for {name} has no version."))?;
    Ok(CheckResult {
        latest_version,
        latest_release_date: None,
        asset_url: None,
        asset_name: None,
        release_notes: None,
    })
}

fn get_json(url: &str) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();
    let response = agent
        .get(url)
        .set("User-Agent", "obtineo/0.1")
        .set("Accept", "application/json")
        .call()
        .map_err(|error| format!("Could not fetch {url}: {error}"))?;
    response
        .into_json::<Value>()
        .map_err(|error| format!("Could not decode {url}: {error}"))
}

fn homebrew_version(metadata: &Value) -> Option<String> {
    if let Some(versions) = metadata.get("versions") {
        for key in ["stable", "latest", "head"] {
            if let Some(version) = versions.get(key).and_then(Value::as_str) {
                return Some(version.to_string());
            }
        }
    }
    metadata
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn select_asset(release: &Value) -> Option<(String, String)> {
    let (platform, architecture) = current_platform();
    select_asset_for(release, platform, architecture)
}

fn select_asset_for(
    release: &Value,
    platform: &str,
    architecture: &str,
) -> Option<(String, String)> {
    let assets = release.get("assets")?.as_array()?;
    assets
        .iter()
        .filter_map(|asset| {
            let name = asset.get("name")?.as_str()?;
            let url = asset.get("browser_download_url")?.as_str()?;
            Some((
                asset_score(name, platform, architecture),
                url.to_string(),
                name.to_string(),
            ))
        })
        .max_by_key(|(score, _, _)| *score)
        .map(|(_, url, name)| (url, name))
}

fn current_platform() -> (&'static str, &'static str) {
    let platform = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        "linux" => "linux",
        _ => "unknown",
    };
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        other => other,
    };
    (platform, architecture)
}

fn asset_score(name: &str, platform: &str, architecture: &str) -> i32 {
    let name = name.to_ascii_lowercase();
    let platform_tokens: &[&str] = match platform {
        "macos" => &["macos", "darwin", "apple", "osx"],
        "windows" => &["windows", "win"],
        "linux" => &["linux"],
        _ => &[],
    };
    let architecture_tokens: &[&str] = match architecture {
        "arm64" => &["arm64", "aarch64"],
        "x86_64" => &["x86_64", "x64", "amd64"],
        _ => &[],
    };
    let mut score = 0;
    if platform_tokens.iter().any(|token| name.contains(token)) {
        score += 10;
    } else {
        score -= 30;
    }
    let platform_extensions: &[&str] = match platform {
        "macos" => &[".pkg", ".dmg", ".app.zip"],
        "windows" => &[".exe", ".msi"],
        "linux" => &[".appimage", ".deb", ".rpm"],
        _ => &[],
    };
    if platform_extensions
        .iter()
        .any(|extension| name.ends_with(extension))
    {
        score += 10;
    }
    if architecture_tokens.iter().any(|token| name.contains(token)) {
        score += 5;
    } else {
        score -= 3;
    }
    if [
        ".dmg",
        ".pkg",
        ".exe",
        ".msi",
        ".appimage",
        ".deb",
        ".rpm",
        ".zip",
    ]
    .iter()
    .any(|extension| name.ends_with(extension))
    {
        score += 2;
    }
    if name.ends_with(".pkg") {
        score += 2;
    }
    if name.contains("source") {
        score -= 4;
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_release_publication_date() {
        let release = json!({
            "published_at": "2026-11-16T00:00:00Z",
            "created_at": "2026-11-15T12:00:00Z"
        });
        assert_eq!(
            release_date(&release).as_deref(),
            Some("2026-11-16T00:00:00Z")
        );

        let created_only = json!({"created_at": "2026-11-15T12:00:00Z"});
        assert_eq!(
            release_date(&created_only).as_deref(),
            Some("2026-11-15T12:00:00Z")
        );
    }

    #[test]
    fn reads_homebrew_versions() {
        let formula = json!({"versions": {"stable": "3.7.0", "head": "HEAD"}});
        let cask = json!({"versions": {"latest": "2.14.8"}});
        assert_eq!(homebrew_version(&formula).as_deref(), Some("3.7.0"));
        assert_eq!(homebrew_version(&cask).as_deref(), Some("2.14.8"));
    }

    #[test]
    fn prefers_a_compatible_asset() {
        let release = json!({
            "assets": [
                {"name": "app-linux-x86_64.AppImage", "browser_download_url": "https://example.com/linux"},
                {"name": "app-macos-arm64.dmg", "browser_download_url": "https://example.com/macos"}
            ]
        });
        let (_, name) = select_asset_for(&release, "macos", "arm64").unwrap();
        assert_eq!(name, "app-macos-arm64.dmg");
    }

    #[test]
    fn prefers_macos_package_over_linux_archive() {
        let release = json!({
            "assets": [
                {"name": "fish-4.10.0-linux-aarch64.tar.xz", "browser_download_url": "https://example.com/linux"},
                {"name": "fish-4.10.0.app.zip", "browser_download_url": "https://example.com/app"},
                {"name": "fish-4.10.0.pkg", "browser_download_url": "https://example.com/pkg"}
            ]
        });
        let (_, name) = select_asset_for(&release, "macos", "arm64").unwrap();
        assert_eq!(name, "fish-4.10.0.pkg");
    }
}

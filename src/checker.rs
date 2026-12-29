use crate::model::TrackedApp;
use serde_json::Value;
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;
use url::Url;

pub struct CheckResult {
    pub latest_version: String,
    pub latest_release_date: Option<String>,
    pub asset_url: Option<String>,
    pub asset_name: Option<String>,
    pub release_notes: Option<String>,
    pub project_description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenValidation {
    Valid { login: String },
    Invalid(String),
    Unavailable(String),
}

pub fn validate_github_token(github_token: Option<&str>) -> Result<TokenValidation, String> {
    validate_github_token_at("https://api.github.com/user", github_token)
}

fn validate_github_token_at(
    user_url: &str,
    github_token: Option<&str>,
) -> Result<TokenValidation, String> {
    let Some(token) = github_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return Ok(TokenValidation::Unavailable(
            "No saved token; using environment or GitHub CLI authentication.".to_string(),
        ));
    };
    let response = match github_request(user_url, Some(token)).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(401, _)) => {
            return Ok(TokenValidation::Invalid(
                "Invalid token (401 Unauthorized).".to_string(),
            ));
        }
        Err(error) => return Err(error.to_string()),
    };
    let user = response
        .into_json::<Value>()
        .map_err(|error| format!("Could not decode GitHub user response: {error}"))?;
    let login = user
        .get("login")
        .and_then(Value::as_str)
        .filter(|login| !login.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "GitHub returned an invalid user response.".to_string())?;
    Ok(TokenValidation::Valid { login })
}

pub fn check_app(app: &TrackedApp, github_token: Option<&str>) -> Result<CheckResult, String> {
    check_repository(&app.url, github_token, app.project_description.clone())
}

fn check_repository(
    repository_url: &str,
    github_token: Option<&str>,
    cached_description: Option<String>,
) -> Result<CheckResult, String> {
    let (owner, repository) = parse_github_repository(repository_url)?;
    let base_url = format!("https://api.github.com/repos/{owner}/{repository}");
    let (description_result, release_result) = std::thread::scope(|scope| {
        let description = cached_description
            .is_none()
            .then(|| scope.spawn(|| get_json(&base_url, github_token)));
        let release =
            scope.spawn(|| get_json(&format!("{base_url}/releases/latest"), github_token));
        (description.map(|handle| handle.join()), release.join())
    });
    let project_description = match description_result {
        Some(Ok(Ok(repository))) => repository_description(&repository).or(cached_description),
        _ => cached_description,
    };

    if let Some(release) = release_result.ok().and_then(|result| result.ok()) {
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
                project_description: project_description.clone(),
            });
        }
    }

    if let Ok(tags) = get_json(&format!("{base_url}/tags?per_page=1"), github_token) {
        if let Some(latest_version) = first_tag(&tags) {
            return Ok(CheckResult {
                latest_version,
                latest_release_date: None,
                asset_url: None,
                asset_name: None,
                release_notes: None,
                project_description: project_description.clone(),
            });
        }
    }

    let commits = get_json(&format!("{base_url}/commits?per_page=1"), github_token)?;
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
        project_description: project_description.clone(),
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

fn repository_description(repository: &Value) -> Option<String> {
    repository
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty())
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

fn github_token() -> Option<String> {
    for name in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(token) = std::env::var(name) {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    gh_auth_token()
}

fn gh_auth_token() -> Option<String> {
    static TOKEN: OnceLock<Option<String>> = OnceLock::new();
    TOKEN
        .get_or_init(|| {
            let output = Command::new("gh").args(["auth", "token"]).output().ok()?;
            if !output.status.success() {
                return None;
            }
            let token = String::from_utf8(output.stdout).ok()?;
            let token = token.trim();
            (!token.is_empty()).then(|| token.to_string())
        })
        .clone()
}

static HTTP_AGENT: OnceLock<ureq::Agent> = OnceLock::new();

fn http_agent() -> &'static ureq::Agent {
    HTTP_AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(15))
            .build()
    })
}

fn github_request(url: &str, configured_token: Option<&str>) -> ureq::Request {
    let request = http_agent()
        .get(url)
        .set("User-Agent", "obtineo/0.1")
        .set("Accept", "application/vnd.github+json");
    if let Some(token) = configured_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
    {
        request.set("Authorization", &format!("Bearer {token}"))
    } else {
        request
    }
}

fn get_json(url: &str, configured_token: Option<&str>) -> Result<Value, String> {
    let token = configured_token.map(str::to_string).or_else(github_token);
    let response = github_request(url, token.as_deref())
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(401, _) => {
                "GitHub rejected the token (401 Unauthorized). Check Settings.".to_string()
            }
            ureq::Error::Status(403, ref response) => {
                let remaining = response.header("X-RateLimit-Remaining");
                if remaining == Some("0") {
                    "GitHub API rate limit exceeded. Check Settings or try later.".to_string()
                } else {
                    format!("GitHub API request forbidden: {error}")
                }
            }
            _ => format!("Could not fetch {url}: {error}"),
        })?;
    response
        .into_json::<Value>()
        .map_err(|error| format!("Could not decode {url}: {error}"))
}

fn select_asset(release: &Value) -> Option<(String, String)> {
    let (platform, architecture) = current_platform();
    select_asset_for_with_musl(release, platform, architecture, cfg!(target_env = "musl"))
}

fn select_asset_for_with_musl(
    release: &Value,
    platform: &str,
    architecture: &str,
    musl: bool,
) -> Option<(String, String)> {
    let assets = release.get("assets")?.as_array()?;
    assets
        .iter()
        .filter(|asset| {
            asset
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !is_metadata_asset(name))
        })
        .filter_map(|asset| {
            let name = asset.get("name")?.as_str()?;
            let url = asset.get("browser_download_url")?.as_str()?;
            Some((
                asset_score(name, platform, architecture, musl),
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

fn is_metadata_asset(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        ".sha256",
        ".sha512",
        ".sha1",
        ".md5",
        ".sha256sum",
        ".sig",
        ".asc",
    ]
    .iter()
    .any(|extension| name.ends_with(extension))
}

fn asset_score(name: &str, platform: &str, architecture: &str, musl: bool) -> i32 {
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
    if platform == "linux" {
        if musl == name.contains("musl") {
            score += 8;
        } else {
            score -= 8;
        }
    }
    if platform == "linux"
        && [".tar.gz", ".tgz", ".tar.xz", ".txz"]
            .iter()
            .any(|extension| name.ends_with(extension))
    {
        score += 8;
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

    fn serve_user_response(
        status: u16,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::{Read, Write};
            let mut request = [0; 2048];
            let _ = stream.read(&mut request);
            let response = format!(
                "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        (format!("http://{address}/user"), handle)
    }

    #[test]
    fn validates_github_token_against_user_endpoint() {
        let (url, server) = serve_user_response(200, r#"{"login":"danielb2"}"#);
        assert_eq!(
            validate_github_token_at(&url, Some("valid-token")).unwrap(),
            TokenValidation::Valid {
                login: "danielb2".to_string()
            }
        );
        server.join().unwrap();

        let (url, server) = serve_user_response(401, r#"{"message":"Bad credentials"}"#);
        assert_eq!(
            validate_github_token_at(&url, Some("invalid-token")).unwrap(),
            TokenValidation::Invalid("Invalid token (401 Unauthorized).".to_string())
        );
        server.join().unwrap();

        assert!(matches!(
            validate_github_token_at(&url, None).unwrap(),
            TokenValidation::Unavailable(_)
        ));
    }

    #[test]
    fn reads_repository_description() {
        let repository = json!({
            "description": "Native macOS menu-bar app showing live charging watts, charger wattage, time-to-full, and battery % next to the battery icon."
        });
        assert_eq!(
            repository_description(&repository).as_deref(),
            Some("Native macOS menu-bar app showing live charging watts, charger wattage, time-to-full, and battery % next to the battery icon.")
        );
        assert_eq!(repository_description(&json!({"description": null})), None);
        assert_eq!(repository_description(&json!({"description": "  "})), None);
    }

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
    fn ignores_checksum_assets_and_prefers_tar_archive() {
        let release = json!({
            "assets": [
                {"name": "obtineo-v0.3.0-linux-x86_64.tar.gz", "browser_download_url": "https://example.com/archive"},
                {"name": "obtineo-v0.3.0-linux-x86_64.tar.gz.sha256", "browser_download_url": "https://example.com/checksum"}
            ]
        });
        let (_, name) = select_asset_for_with_musl(&release, "linux", "x86_64", false).unwrap();
        assert_eq!(name, "obtineo-v0.3.0-linux-x86_64.tar.gz");
    }

    #[test]
    fn prefers_musl_archive_on_alpine() {
        let release = json!({
            "assets": [
                {"name": "obtineo-v0.3.0-linux-x86_64.tar.gz", "browser_download_url": "https://example.com/gnu"},
                {"name": "obtineo-v0.3.0-linux-x86_64-musl.tar.gz", "browser_download_url": "https://example.com/musl"},
                {"name": "obtineo-v0.3.0-linux-x86_64-musl.tar.gz.sha256", "browser_download_url": "https://example.com/checksum"}
            ]
        });
        let (_, name) = select_asset_for_with_musl(&release, "linux", "x86_64", true).unwrap();
        assert_eq!(name, "obtineo-v0.3.0-linux-x86_64-musl.tar.gz");
        let (_, name) = select_asset_for_with_musl(&release, "linux", "x86_64", false).unwrap();
        assert_eq!(name, "obtineo-v0.3.0-linux-x86_64.tar.gz");
    }

    #[test]
    fn prefers_a_compatible_asset() {
        let release = json!({
            "assets": [
                {"name": "app-linux-x86_64.AppImage", "browser_download_url": "https://example.com/linux"},
                {"name": "app-macos-arm64.dmg", "browser_download_url": "https://example.com/macos"}
            ]
        });
        let (_, name) = select_asset_for_with_musl(&release, "macos", "arm64", false).unwrap();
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
        let (_, name) = select_asset_for_with_musl(&release, "macos", "arm64", false).unwrap();
        assert_eq!(name, "fish-4.10.0.pkg");
    }
}

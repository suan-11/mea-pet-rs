//! Safe metadata-only GitHub Release update checker (Phase 3C).
//!
//! Strictly read-only: queries release JSON and optional `SHA256SUMS.txt` (10 s timeout),
//! compares semantic versions, and returns a structured result for user display.
//! NEVER downloads installers, NEVER overwrites user files, and pairs with
//! `meapet_config::assert_update_safe` for fail-closed user-data protection.

use std::time::Duration;

use meapet_config::UpdateConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_RELEASE_PAGE_URL: &str = "https://github.com/suan-11/mea-pet-rs/releases/latest";
const CHECK_TIMEOUT_SECS: u64 = 10;
const NOTES_DISPLAY_LIMIT: usize = 800;

/// Structured update check result (`update_available` / `up_to_date` / `error`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheckResult {
    pub status: String,
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub release_notes: String,
    pub asset_name: String,
    pub asset_download_url: String,
    pub asset_sha256: String,
    pub error: String,
}

impl UpdateCheckResult {
    fn error(current: &str, reason: impl Into<String>) -> Self {
        Self {
            status: "error".to_string(),
            current_version: current.to_string(),
            latest_version: String::new(),
            release_url: DEFAULT_RELEASE_PAGE_URL.to_string(),
            release_notes: String::new(),
            asset_name: String::new(),
            asset_download_url: String::new(),
            asset_sha256: String::new(),
            error: reason.into(),
        }
    }
}

/// Parses a semver-like version string (`v1.2.3`, `1.2`, `0.2.0-rc.1`) into `(major, minor, patch, is_prerelease)`.
pub fn parse_version(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let parsed = parse_semver(raw)?;
    Some((
        parsed.major,
        parsed.minor,
        parsed.patch,
        !parsed.pre.is_empty(),
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedVersion {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            },
            ord => ord,
        }
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_semver(raw: &str) -> Option<ParsedVersion> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split_once('+').map_or(trimmed, |(left, _)| left);
    if without_build.is_empty() {
        return None;
    }
    let (core, pre_raw) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }

    let mut pre = Vec::new();
    if let Some(pre_str) = pre_raw {
        if pre_str.is_empty() {
            return None;
        }
        for seg in pre_str.split('.') {
            if seg.is_empty() {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                pre.push(PreId::Numeric(seg.parse::<u64>().ok()?));
            } else {
                pre.push(PreId::AlphaNum(seg.to_string()));
            }
        }
    }

    Some(ParsedVersion {
        major,
        minor,
        patch,
        pre,
    })
}

/// Returns `Some(true)` if `candidate` is strictly newer than `current` per SemVer 2.0.0.
pub fn is_newer_version(candidate: &str, current: &str) -> Option<bool> {
    let cand = parse_semver(candidate)?;
    let cur = parse_semver(current)?;
    Some(cand > cur)
}

fn resolve_request_url(raw_url: &str, include_prerelease: bool) -> String {
    let trimmed = raw_url.trim();
    if !include_prerelease {
        return trimmed.to_string();
    }
    if let Ok(mut parsed) = reqwest::Url::parse(trimmed) {
        let path_trimmed = parsed.path().trim_end_matches('/');
        if path_trimmed
            .to_ascii_lowercase()
            .ends_with("/releases/latest")
        {
            let new_path = path_trimmed[..path_trimmed.len() - "/latest".len()].to_string();
            parsed.set_path(&new_path);
            if parsed.query().is_none() {
                parsed.set_query(Some("per_page=10"));
            }
            return parsed.to_string();
        }
    }
    trimmed.to_string()
}

fn eligible_release(
    item: &Value,
    include_prerelease: bool,
) -> Option<(&Value, &str, ParsedVersion)> {
    let tag = item.get("tag_name").and_then(Value::as_str)?.trim();
    if tag.is_empty() {
        return None;
    }
    let is_draft = item.get("draft").and_then(Value::as_bool).unwrap_or(false);
    if is_draft {
        return None;
    }
    let parsed = parse_semver(tag)?;
    let is_pre = item
        .get("prerelease")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !parsed.pre.is_empty();
    if !include_prerelease && is_pre {
        return None;
    }
    Some((item, tag, parsed))
}

/// Extracts the 64-hex SHA256 digest matching `asset_name` from `SHA256SUMS.txt`.
pub fn sha256_from_sums_text(text: &str, asset_name: &str) -> String {
    let needle = asset_name.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return String::new();
    }
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(name_raw) = parts.next() else {
            continue;
        };
        let name = name_raw
            .trim_start_matches('*')
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if name == needle && digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return digest.to_ascii_lowercase();
        }
    }
    String::new()
}

fn pick_release_asset<'a>(assets: &'a [Value], tag: &str) -> Option<&'a Value> {
    // A release may contain older builds, optional packs, and other platforms.
    // If no matching core has a usable download URL, keep only the release page.
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "win64",
        ("linux", "x86_64") => "linux64",
        _ => return None,
    };
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let expected = format!("MeaPet-{platform}-core-v{version}.zip");
    assets.iter().find(|asset| {
        asset["name"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&expected))
            && asset["browser_download_url"]
                .as_str()
                .and_then(|url| reqwest::Url::parse(url).ok())
                .is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
    })
}

/// Queries the configured release API endpoint (metadata only; never downloads binaries).
pub async fn check_for_updates(current_version: &str, cfg: &UpdateConfig) -> UpdateCheckResult {
    let url = cfg.release_api_url.trim();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return UpdateCheckResult::error(current_version, "更新接口地址不是合法的 http(s) URL");
    }
    let request_url = resolve_request_url(url, cfg.include_prerelease);

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(CHECK_TIMEOUT_SECS))
        .user_agent(format!("MeaPet/{current_version}"))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return UpdateCheckResult::error(current_version, format!("无法创建 HTTP 客户端: {e}"))
        }
    };

    let resp = match client
        .get(&request_url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return UpdateCheckResult::error(current_version, format!("网络请求失败: {e}")),
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let reason = if code == 404
            && !cfg.include_prerelease
            && request_url
                .to_ascii_lowercase()
                .trim_end_matches('/')
                .ends_with("/releases/latest")
        {
            "GitHub API 返回 HTTP 404（当前稳定通道尚未发布正式版本，可开启预发布通道检查）"
                .to_string()
        } else {
            format!("GitHub API 返回 HTTP {code}")
        };
        return UpdateCheckResult::error(current_version, reason);
    }

    let payload: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => {
            return UpdateCheckResult::error(
                current_version,
                format!("Release 元数据解析失败: {e}"),
            )
        }
    };

    let selected = if let Some(items) = payload.as_array() {
        let Some((best, _, _)) = items
            .iter()
            .filter_map(|item| eligible_release(item, cfg.include_prerelease))
            .max_by(|a, b| a.2.cmp(&b.2))
        else {
            let reason = if cfg.include_prerelease {
                "更新接口未返回可用的 Release 记录"
            } else {
                "稳定更新通道暂无已发布的正式版本（可开启预发布通道检查）"
            };
            return UpdateCheckResult::error(current_version, reason);
        };
        best
    } else {
        let tag = payload
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if tag.is_empty() {
            return UpdateCheckResult::error(current_version, "Release 元数据缺少 tag_name");
        }
        let is_draft = payload
            .get("draft")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_pre_flag = payload
            .get("prerelease")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let parsed_pre = parse_version(tag).map(|v| v.3).unwrap_or(false);
        if is_draft || (!cfg.include_prerelease && (is_pre_flag || parsed_pre)) {
            return UpdateCheckResult::error(current_version, "稳定更新通道不提供草稿或预发布版本");
        }
        &payload
    };

    let tag = selected
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let Some(newer) = is_newer_version(tag, current_version) else {
        return UpdateCheckResult::error(
            current_version,
            format!("无法比较版本号 (tag={tag}, current={current_version})"),
        );
    };
    let release_url = selected
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_RELEASE_PAGE_URL)
        .to_string();

    if !newer {
        return UpdateCheckResult {
            status: "up_to_date".to_string(),
            current_version: current_version.to_string(),
            latest_version: tag.to_string(),
            release_url,
            release_notes: String::new(),
            asset_name: String::new(),
            asset_download_url: String::new(),
            asset_sha256: String::new(),
            error: String::new(),
        };
    }

    let assets = selected
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let chosen = pick_release_asset(assets, tag);
    let asset_name = chosen
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let asset_download_url = chosen
        .and_then(|a| a.get("browser_download_url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut asset_sha256 = chosen
        .and_then(|a| a.get("digest"))
        .and_then(Value::as_str)
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .unwrap_or_default();

    if asset_sha256.is_empty() && !asset_name.is_empty() {
        if let Some(sums_url) = assets.iter().find_map(|a| {
            let is_sums = a.get("name").and_then(Value::as_str) == Some("SHA256SUMS.txt");
            if is_sums {
                a.get("browser_download_url").and_then(Value::as_str)
            } else {
                None
            }
        }) {
            if let Ok(sums_resp) = client.get(sums_url).send().await {
                if sums_resp.status().is_success() {
                    if let Ok(txt) = sums_resp.text().await {
                        asset_sha256 = sha256_from_sums_text(&txt, &asset_name);
                    }
                }
            }
        }
    }

    let mut notes = selected
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if notes.chars().count() > NOTES_DISPLAY_LIMIT {
        notes = format!(
            "{}…（全文见下载页）",
            notes.chars().take(NOTES_DISPLAY_LIMIT).collect::<String>()
        );
    }

    UpdateCheckResult {
        status: "update_available".to_string(),
        current_version: current_version.to_string(),
        latest_version: tag.to_string(),
        release_url,
        release_notes: notes,
        asset_name,
        asset_download_url,
        asset_sha256,
        error: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::http::Uri;
    use axum::routing::get;
    use axum::Router;
    use serde_json::json;
    use tokio::net::TcpListener;

    use super::*;

    async fn mock_release(
        release: impl FnOnce(&str) -> Value,
        sums: String,
    ) -> (UpdateConfig, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let metadata = release(&base).to_string();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let app = Router::new().fallback(get(move |uri: Uri| {
            log.lock().unwrap().push(uri.to_string());
            let body = match uri.path() {
                "/latest" => metadata.clone(),
                "/SHA256SUMS.txt" => sums.clone(),
                _ => String::new(),
            };
            async move { body }
        }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let cfg = UpdateConfig {
            release_api_url: format!("{base}/latest"),
            include_prerelease: false,
        };
        (cfg, requests)
    }

    #[tokio::test]
    async fn update_without_a_usable_platform_zip_returns_only_the_release_page() {
        let page = "https://example.invalid/releases/v0.1.1";
        let (cfg, requests) = mock_release(
            |base| json!({
                "tag_name": "v0.1.1",
                "html_url": page,
                "assets": [
                    {"name": "source.zip", "browser_download_url": format!("{base}/source.zip")},
                    {"name": "MeaPet-win64-core-v0.1.0.zip", "browser_download_url": format!("{base}/old.zip")},
                    {"name": "MeaPet-win64-full-v0.1.1.zip", "browser_download_url": format!("{base}/full.zip")},
                    {"name": "MeaPet-win64-core-v0.1.1.zip", "browser_download_url": ""},
                    {"name": "MeaPet-linux64-core-v0.1.1.zip"},
                    {"name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/SHA256SUMS.txt")}
                ]
            }),
            String::new(),
        )
        .await;
        let result = check_for_updates("0.1.0", &cfg).await;
        assert_eq!(result.status, "update_available");
        assert_eq!(result.release_url, page);
        assert!(result.asset_name.is_empty());
        assert!(result.asset_download_url.is_empty());
        assert!(result.asset_sha256.is_empty());
        assert_eq!(*requests.lock().unwrap(), ["/latest"]);
    }

    #[tokio::test]
    async fn update_selects_the_tagged_platform_core_and_never_fetches_a_zip() {
        let windows = "MeaPet-win64-core-v0.1.1.zip";
        let linux = "MeaPet-linux64-core-v0.1.1.zip";
        let zip = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => windows,
            ("linux", "x86_64") => linux,
            _ => return,
        };
        let sha = "a".repeat(64);
        let sums = format!("{}  other.zip\r\n{sha}  {zip}\r\n", "b".repeat(64));
        let (cfg, requests) = mock_release(
            |base| json!({
                "tag_name": "v0.1.1",
                "assets": [
                    {"name": "MeaPet-win64-core-v0.1.0.zip", "browser_download_url": format!("{base}/old.zip")},
                    {"name": zip, "browser_download_url": "https://"},
                    {"name": zip, "browser_download_url": "/relative.zip"},
                    {"name": zip, "browser_download_url": "ftp://example.invalid/core.zip"},
                    {"name": linux, "browser_download_url": format!("{base}/{linux}")},
                    {"name": windows, "browser_download_url": format!("{base}/{windows}")},
                    {"name": zip, "browser_download_url": format!("{base}/mirror/{zip}")},
                    {"name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/SHA256SUMS.txt")}
                ]
            }),
            sums,
        )
        .await;
        let result = check_for_updates("0.1.0", &cfg).await;
        assert_eq!(result.status, "update_available", "{}", result.error);
        assert_eq!(result.latest_version, "v0.1.1");
        assert_eq!(result.asset_name, zip);
        let base = cfg.release_api_url.strip_suffix("/latest").unwrap();
        assert_eq!(result.asset_download_url, format!("{base}/{zip}"));
        assert_eq!(result.asset_sha256, sha);
        assert_eq!(
            result.release_url,
            "https://github.com/suan-11/mea-pet-rs/releases/latest"
        );

        let current = check_for_updates("0.1.1", &cfg).await;
        assert_eq!(current.status, "up_to_date");
        assert_eq!(
            *requests.lock().unwrap(),
            ["/latest", "/SHA256SUMS.txt", "/latest"]
        );
    }

    #[test]
    fn semver_prerelease_and_build_metadata_precedence() {
        assert_eq!(parse_version("v0.2.0-rc.1"), Some((0, 2, 0, true)));
        assert_eq!(parse_version("0.2.0+build.42"), Some((0, 2, 0, false)));
        assert_eq!(parse_version("0.2.0-rc.1+build.42"), Some((0, 2, 0, true)));
        assert_eq!(parse_version("0.2.0-"), None);
        assert_eq!(parse_version("0.2.0-rc..1"), None);

        assert_eq!(is_newer_version("v0.2.0-rc.2", "0.2.0-rc.1"), Some(true));
        assert_eq!(is_newer_version("v0.2.0-rc.10", "0.2.0-rc.2"), Some(true));
        assert_eq!(is_newer_version("v0.2.0-rc.1", "0.2.0-beta.9"), Some(true));
        assert_eq!(is_newer_version("v0.2.0-rc.1.1", "0.2.0-rc.1"), Some(true));
        assert_eq!(is_newer_version("v0.2.0", "0.2.0-rc.10"), Some(true));
        assert_eq!(is_newer_version("v0.2.0-rc.1", "0.2.0-rc.1"), Some(false));
        assert_eq!(is_newer_version("v0.2.0-rc.2", "0.2.0"), Some(false));
        assert_eq!(
            is_newer_version("v0.2.0+build.2", "0.2.0+build.1"),
            Some(false)
        );
    }

    #[test]
    fn prerelease_channel_rewrites_github_latest_endpoint_to_releases_list() {
        let latest = "https://api.github.com/repos/suan-11/mea-pet-rs/releases/latest";
        assert_eq!(resolve_request_url(latest, false), latest);
        assert_eq!(
            resolve_request_url(latest, true),
            "https://api.github.com/repos/suan-11/mea-pet-rs/releases?per_page=10"
        );
        let custom = "https://example.invalid/custom/feed.json";
        assert_eq!(resolve_request_url(custom, true), custom);
    }

    #[tokio::test]
    async fn prerelease_channel_queries_releases_list_and_picks_highest_non_draft() {
        let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => "win64",
            ("linux", "x86_64") => "linux64",
            _ => return,
        };
        let zip = format!("MeaPet-{platform}-core-v0.2.0-rc.2.zip");
        let sha = "c".repeat(64);
        let sums = format!("{sha}  {zip}\n");

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let list_payload = json!([
            {
                "tag_name": "v0.2.0-rc.9",
                "draft": true,
                "prerelease": true,
                "html_url": format!("{base}/draft")
            },
            {
                "tag_name": "v0.2.0-rc.1",
                "draft": false,
                "prerelease": true,
                "html_url": format!("{base}/rc1")
            },
            {
                "tag_name": "v0.2.0-rc.2",
                "draft": false,
                "prerelease": true,
                "html_url": format!("{base}/rc2"),
                "body": "RC2 fixes",
                "assets": [
                    {"name": zip, "browser_download_url": format!("{base}/{zip}")},
                    {"name": "SHA256SUMS.txt", "browser_download_url": format!("{base}/SHA256SUMS.txt")}
                ]
            },
            {
                "tag_name": "v0.1.0",
                "draft": false,
                "prerelease": false,
                "html_url": format!("{base}/v010")
            }
        ])
        .to_string();

        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let app = Router::new().fallback(get(move |uri: Uri| {
            log.lock().unwrap().push(uri.to_string());
            let body = match uri.path() {
                "/repos/suan-11/mea-pet-rs/releases" => {
                    (axum::http::StatusCode::OK, list_payload.clone())
                }
                "/SHA256SUMS.txt" => (axum::http::StatusCode::OK, sums.clone()),
                _ => (axum::http::StatusCode::NOT_FOUND, String::new()),
            };
            async move { body }
        }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let pre_cfg = UpdateConfig {
            release_api_url: format!("{base}/repos/suan-11/mea-pet-rs/releases/latest"),
            include_prerelease: true,
        };
        let res = check_for_updates("0.2.0-rc.1", &pre_cfg).await;
        assert_eq!(res.status, "update_available", "{}", res.error);
        assert_eq!(res.latest_version, "v0.2.0-rc.2");
        assert_eq!(res.asset_name, zip);
        assert_eq!(res.asset_sha256, sha);
        assert_eq!(res.release_notes, "RC2 fixes");

        let stable_list_cfg = UpdateConfig {
            release_api_url: format!("{base}/repos/suan-11/mea-pet-rs/releases"),
            include_prerelease: false,
        };
        let stable = check_for_updates("0.1.0", &stable_list_cfg).await;
        assert_eq!(stable.status, "up_to_date", "{}", stable.error);
        assert_eq!(stable.latest_version, "v0.1.0");

        let stable_latest_404 = UpdateConfig {
            release_api_url: format!("{base}/repos/suan-11/mea-pet-rs/releases/latest"),
            include_prerelease: false,
        };
        let not_found = check_for_updates("0.2.0-rc.1", &stable_latest_404).await;
        assert_eq!(not_found.status, "error");
        assert!(not_found.error.contains("HTTP 404"));
        assert!(not_found.error.contains("预发布"));

        assert_eq!(
            *requests.lock().unwrap(),
            [
                "/repos/suan-11/mea-pet-rs/releases?per_page=10",
                "/SHA256SUMS.txt",
                "/repos/suan-11/mea-pet-rs/releases",
                "/repos/suan-11/mea-pet-rs/releases/latest",
            ]
        );
    }
}

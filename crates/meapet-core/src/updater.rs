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

pub const DEFAULT_RELEASE_PAGE_URL: &str =
    "https://github.com/suan-11/mea-pet-rs/releases/latest";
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
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let (core, is_pre) = match trimmed.split_once(['-', '+']) {
        Some((c, rest)) => (c, !rest.is_empty()),
        None => (trimmed, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, is_pre))
}

/// Returns `Some(true)` if `candidate` is strictly newer than `current`.
pub fn is_newer_version(candidate: &str, current: &str) -> Option<bool> {
    let (c_maj, c_min, c_pat, c_pre) = parse_version(candidate)?;
    let (cur_maj, cur_min, cur_pat, cur_pre) = parse_version(current)?;
    match (c_maj, c_min, c_pat).cmp(&(cur_maj, cur_min, cur_pat)) {
        std::cmp::Ordering::Greater => Some(true),
        std::cmp::Ordering::Less => Some(false),
        std::cmp::Ordering::Equal => Some(!c_pre && cur_pre),
    }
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
        if name == needle
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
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

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(CHECK_TIMEOUT_SECS))
        .user_agent(format!("MeaPet/{current_version}"))
        .build()
    {
        Ok(c) => c,
        Err(e) => return UpdateCheckResult::error(current_version, format!("无法创建 HTTP 客户端: {e}")),
    };

    let resp = match client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return UpdateCheckResult::error(current_version, format!("网络请求失败: {e}")),
    };
    if !resp.status().is_success() {
        return UpdateCheckResult::error(
            current_version,
            format!("GitHub API 返回 HTTP {}", resp.status().as_u16()),
        );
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

    let tag = payload
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if tag.is_empty() {
        return UpdateCheckResult::error(current_version, "Release 元数据缺少 tag_name");
    }

    let is_draft = payload.get("draft").and_then(Value::as_bool).unwrap_or(false);
    let is_pre_flag = payload
        .get("prerelease")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let parsed_pre = parse_version(tag).map(|v| v.3).unwrap_or(false);
    if is_draft || (!cfg.include_prerelease && (is_pre_flag || parsed_pre)) {
        return UpdateCheckResult::error(
            current_version,
            "稳定更新通道不提供草稿或预发布版本",
        );
    }

    let Some(newer) = is_newer_version(tag, current_version) else {
        return UpdateCheckResult::error(
            current_version,
            format!("无法比较版本号 (tag={tag}, current={current_version})"),
        );
    };
    let release_url = payload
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

    let assets = payload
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

    let mut notes = payload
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
}

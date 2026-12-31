//! OneBot v11 configuration validation, loopback fail-closed checks, and 17-action Hub allowlist
//! (`docs/onebot-architecture.md` §6.4, §7.2, §10).

use std::collections::HashSet;
use std::net::IpAddr;

use meapet_config::{is_env_placeholder, resolve_env, OneBotConfig, OneBotReverseWsConfig};
use url::Url;

/// Resolves a OneBot token field through `meapet_config::resolve_env` in fail-closed mode:
/// if a `$ENV_VAR` / `${ENV_VAR}` placeholder is configured but resolves to empty, returns `Err`.
pub fn resolve_onebot_token(label: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let resolved = resolve_env(trimmed);
    if is_env_placeholder(trimmed) && resolved.is_empty() {
        return Err(format!(
            "{label} 引用的环境变量 '{trimmed}' 未设置，拒绝以空令牌或字面量占位符启动。"
        ));
    }
    Ok(resolved)
}

/// Exact 17 allowed Hub actions (read-only + message sending).
/// Admin/moderation actions (kick, ban, whole-ban, set_card, etc.) are strictly rejected (`retcode = 103`).
pub const HUB_ALLOWED_ACTIONS: &[&str] = &[
    "send_private_msg",
    "send_group_msg",
    "send_msg",
    "delete_msg",
    "get_msg",
    "get_forward_msg",
    "get_login_info",
    "get_stranger_info",
    "get_friend_list",
    "get_group_info",
    "get_group_list",
    "get_group_member_info",
    "get_group_member_list",
    "get_status",
    "get_version_info",
    "can_send_image",
    "can_send_record",
];

pub const HUB_SEND_ACTIONS: &[&str] = &["send_private_msg", "send_group_msg", "send_msg"];

pub fn is_hub_action_allowed(action: &str, allow_send: bool) -> bool {
    if !HUB_ALLOWED_ACTIONS.contains(&action) {
        return false;
    }
    if !allow_send && HUB_SEND_ACTIONS.contains(&action) {
        return false;
    }
    true
}

pub fn is_loopback_bind(host: &str) -> bool {
    let clean = host.trim().trim_start_matches('[').trim_end_matches(']');
    if clean.eq_ignore_ascii_case("localhost") {
        return true;
    }
    clean
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

pub fn normalize_http_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        "/".to_string()
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        format!("/{trimmed}")
    }
}

// Use one spelling for route conflict checks and actual binding. This also
// handles IPv6 literals with and without brackets.
pub(crate) fn bind_host(host: &str) -> String {
    OneBotReverseWsConfig::bind_ip(host)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| host.trim().to_ascii_lowercase())
}

/// Validates [`OneBotConfig`] and returns human-readable errors for unusable or unsafe settings.
pub fn validate_onebot_config(cfg: &OneBotConfig) -> Vec<String> {
    let mut issues = Vec::new();
    if !cfg.enabled || !cfg.has_transport() {
        return issues;
    }

    // Both conversation switches off means a deliberate passive connection.
    // Keep validating the actual listeners and authentication, but do not
    // require a reply transport when no pet reply can be requested.
    let pet_can_reply = matches!(cfg.reply_mode.as_str(), "pet" | "both")
        && (cfg.allow.private || cfg.allow.groups);

    if cfg.forward_ws.enabled {
        match Url::parse(cfg.forward_ws.url.trim()) {
            Ok(u) if matches!(u.scheme(), "ws" | "wss") && u.host_str().is_some() => {}
            _ => {
                issues.push("onebot.forward_ws.url 必须是合法的 ws:// 或 wss:// 地址。".to_string())
            }
        }
    }

    if cfg.http_api.enabled {
        match Url::parse(cfg.http_api.api_base.trim()) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {}
            _ => issues.push(
                "onebot.http_api.api_base 必须是合法的 http:// 或 https:// 地址。".to_string(),
            ),
        }
    }

    if pet_can_reply
        && cfg.http_post.enabled
        && !cfg.http_api.enabled
        && !cfg.forward_ws.enabled
        && !cfg.reverse_ws.enabled
    {
        issues.push(
            "已启用 http_post 接收事件，但未启用 http_api（或 WS），将无法发送回复。".to_string(),
        );
    }

    // Fail-closed $ENV_VAR resolution for all 6 token fields (never accept literal "$VAR")
    let mut check_token = |enabled: bool, label: &str, raw: &str| -> String {
        if !enabled {
            return String::new();
        }
        match resolve_onebot_token(label, raw) {
            Ok(tok) => tok,
            Err(err) => {
                issues.push(err);
                String::new()
            }
        }
    };
    let _ = check_token(
        cfg.forward_ws.enabled,
        "onebot.forward_ws.access_token",
        &cfg.forward_ws.access_token,
    );
    let rev_tok = check_token(
        cfg.reverse_ws.enabled,
        "onebot.reverse_ws.access_token",
        &cfg.reverse_ws.access_token,
    );
    let _ = check_token(
        cfg.http_api.enabled,
        "onebot.http_api.access_token",
        &cfg.http_api.access_token,
    );
    let post_tok = check_token(
        cfg.http_post.enabled,
        "onebot.http_post.access_token",
        &cfg.http_post.access_token,
    );
    let hub_tok = check_token(
        cfg.hub.enabled,
        "onebot.hub.access_token",
        &cfg.hub.access_token,
    );
    if cfg.hub.enabled && !cfg.hub.push_token.trim().is_empty() {
        let _ = check_token(true, "onebot.hub.push_token", &cfg.hub.push_token);
    }

    // Fail-closed non-loopback checks + mandatory non-empty token when remote access is allowed
    if cfg.reverse_ws.enabled {
        let ip = OneBotReverseWsConfig::bind_ip(&cfg.reverse_ws.host);
        let path = normalize_http_path(&cfg.reverse_ws.path);
        if path.contains(['?', '#', '*', '\\'])
            || path.chars().any(|c| c.is_control() || c.is_whitespace())
            || path.contains("://")
            || path
                .split('/')
                .any(|s| s.starts_with(':') || matches!(s, "." | ".."))
        {
            issues.push("onebot.reverse_ws.path 必须是固定路径。".to_owned());
        }
        let remote = ip.is_some_and(|ip| !ip.is_loopback());
        if ip.is_none() {
            issues.push("onebot.reverse_ws.host 必须是本机 IP 或 localhost。".to_owned());
        } else if remote && !cfg.reverse_ws.allow_insecure_remote {
            issues.push(
                "onebot.reverse_ws 监听非回环地址需显式开启 allow_insecure_remote。".to_string(),
            );
        } else if (remote || cfg.reverse_ws.allow_insecure_remote) && rev_tok.is_empty() {
            issues.push("onebot.reverse_ws 开启 allow_insecure_remote 或监听非回环地址时必须配置非空 access_token。".to_string());
        }
    }
    if cfg.http_post.enabled {
        let remote = !is_loopback_bind(&cfg.http_post.host);
        if remote && !cfg.http_post.allow_insecure_remote {
            issues.push(
                "onebot.http_post 监听非回环地址需显式开启 allow_insecure_remote。".to_string(),
            );
        } else if (remote || cfg.http_post.allow_insecure_remote) && post_tok.is_empty() {
            issues.push("onebot.http_post 开启 allow_insecure_remote 或监听非回环地址时必须配置非空 access_token。".to_string());
        }
    }
    if cfg.hub.enabled {
        let remote = !is_loopback_bind(&cfg.hub.host);
        if remote && !cfg.hub.allow_insecure_remote {
            issues.push("onebot.hub 监听非回环地址需显式开启 allow_insecure_remote。".to_string());
        } else if (remote || cfg.hub.allow_insecure_remote) && hub_tok.is_empty() {
            issues.push("onebot.hub 开启 allow_insecure_remote 或监听非回环地址时必须配置非空 access_token。".to_string());
        }
    }
    if cfg.hub.enabled {
        for raw_url in &cfg.hub.push_urls {
            let trimmed = raw_url.trim();
            if trimmed.is_empty() {
                continue;
            }
            match Url::parse(trimmed) {
                Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {}
                _ => issues.push(format!(
                    "onebot.hub.push_urls 包含非法的 http(s) 地址: {trimmed}"
                )),
            }
        }
    }

    // Duplicate (host, port, path) route collision check
    let mut routes: HashSet<(String, u16, String)> = HashSet::new();
    let mut register_route = |label: &str, host: &str, port: u16, path: &str| {
        let key = (bind_host(host), port, normalize_http_path(path));
        if !routes.insert(key.clone()) {
            issues.push(format!(
                "OneBot 接收端点路由冲突（{label} 与已有端点共享 {}:{}{}，会被路由遮蔽）。",
                key.0, key.1, key.2
            ));
        }
    };
    if cfg.reverse_ws.enabled {
        register_route(
            "reverse_ws",
            &cfg.reverse_ws.host,
            cfg.reverse_ws.port,
            &cfg.reverse_ws.path,
        );
    }
    if cfg.http_post.enabled {
        register_route(
            "http_post",
            &cfg.http_post.host,
            cfg.http_post.port,
            &cfg.http_post.path,
        );
    }
    if cfg.hub.enabled {
        register_route("hub.ws", &cfg.hub.host, cfg.hub.port, &cfg.hub.ws_path);
        register_route("hub.http", &cfg.hub.host, cfg.hub.port, &cfg.hub.http_path);
    }

    issues
}

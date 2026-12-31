//! Strict security validation, 6-step middleware checks, and TLS/mTLS config builder
//! for Companion MCP (`docs/backend-and-control.md` §8.1–§8.2).

use std::collections::VecDeque;
use std::fs;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use subtle::ConstantTimeEq;
use url::Url;

pub const MIN_AUTH_TOKEN_LEN: usize = 32;
pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024; // 1 MiB
pub const DEFAULT_RATE_LIMIT_PER_MIN: usize = 120;

/// Configuration for [`crate::CompanionMcpServer`].
#[derive(Clone, Debug)]
pub struct McpServerConfig {
    pub listen_host: String,
    pub port: u16,
    pub allowed_agent_ip: String,
    pub auth_token: String,
    pub allow_insecure_http: bool,
    pub cert_file: String,
    pub key_file: String,
    pub ca_file: String,
    pub max_body_bytes: usize,
    pub rate_limit_per_minute: usize,
}

impl Default for McpServerConfig {
    fn default() -> Self {
        Self {
            listen_host: "127.0.0.1".to_string(),
            port: 8765,
            allowed_agent_ip: "127.0.0.1".to_string(),
            auth_token: String::new(),
            allow_insecure_http: false,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            rate_limit_per_minute: DEFAULT_RATE_LIMIT_PER_MIN,
        }
    }
}

/// Validated runtime settings derived from [`McpServerConfig`].
#[derive(Clone)]
pub struct ValidatedMcpConfig {
    pub listen_ip: IpAddr,
    pub port: u16,
    pub allowed_ip: IpAddr,
    pub auth_token: Vec<u8>,
    pub use_tls: bool,
    pub tls_config: Option<Arc<ServerConfig>>,
    pub max_body_bytes: usize,
    pub rate_limit_per_minute: usize,
}

impl McpServerConfig {
    /// Validates all security invariants from `docs/backend-and-control.md` §8 before binding.
    pub fn validate(&self) -> Result<ValidatedMcpConfig, String> {
        let listen_ip = parse_concrete_ip(&self.listen_host, "listen_host")?;
        let allowed_ip = parse_concrete_ip(&self.allowed_agent_ip, "allowed_agent_ip")?;

        let token = self.auth_token.trim();
        if token.len() < MIN_AUTH_TOKEN_LEN {
            return Err(format!(
                "Companion MCP auth_token 长度不足 {MIN_AUTH_TOKEN_LEN} 个字符，拒绝启动。"
            ));
        }

        let has_cert = !self.cert_file.trim().is_empty();
        let has_key = !self.key_file.trim().is_empty();
        if has_cert ^ has_key {
            return Err("只配置了 cert_file 或 key_file 其中之一，拒绝启动。".to_string());
        }

        let use_tls = has_cert && has_key;
        if !listen_ip.is_loopback() && !use_tls && !self.allow_insecure_http {
            return Err(
                "非回环监听默认要求 HTTPS（cert_file + key_file）；可信内网明文 HTTP 必须显式设置 allow_insecure_http=true。"
                    .to_string(),
            );
        }

        if !self.ca_file.trim().is_empty() && !use_tls {
            return Err("启用 mTLS (ca_file) 必须同时配置 cert_file 与 key_file。".to_string());
        }

        let tls_config = if use_tls {
            Some(build_server_tls_config(
                self.cert_file.trim(),
                self.key_file.trim(),
                self.ca_file.trim(),
            )?)
        } else {
            None
        };

        Ok(ValidatedMcpConfig {
            listen_ip,
            port: self.port,
            allowed_ip,
            auth_token: token.as_bytes().to_vec(),
            use_tls,
            tls_config,
            max_body_bytes: self.max_body_bytes.max(4096),
            rate_limit_per_minute: self.rate_limit_per_minute.max(1),
        })
    }
}

/// Parses a concrete IP literal, rejecting hostnames, CIDRs, `0.0.0.0`, and `::`.
pub fn parse_concrete_ip(raw: &str, field_name: &str) -> Result<IpAddr, String> {
    let trimmed = raw.trim();
    let ip = trimmed.parse::<IpAddr>().map_err(|_| {
        format!("{field_name} 必须是具体 IP 字面量（不能使用主机名或网段），收到 '{trimmed}'")
    })?;
    if ip.is_unspecified() {
        return Err(format!("{field_name} 不允许使用通配监听地址 {ip}"));
    }
    Ok(ip)
}

fn build_server_tls_config(
    cert_file: &str,
    key_file: &str,
    ca_file: &str,
) -> Result<Arc<ServerConfig>, String> {
    let cert_bytes =
        fs::read(cert_file).map_err(|e| format!("无法读取 cert_file '{cert_file}': {e}"))?;
    let mut cert_cursor = std::io::Cursor::new(cert_bytes);
    let certs: Vec<_> = rustls_pemfile::certs(&mut cert_cursor)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("解析 cert_file PEM 失败: {e}"))?;
    if certs.is_empty() {
        return Err("cert_file 中未包含有效证书。".to_string());
    }

    let key_bytes =
        fs::read(key_file).map_err(|e| format!("无法读取 key_file '{key_file}': {e}"))?;
    let mut key_cursor = std::io::Cursor::new(key_bytes);
    let key = rustls_pemfile::private_key(&mut key_cursor)
        .map_err(|e| format!("解析 key_file PEM 失败: {e}"))?
        .ok_or_else(|| "key_file 中未包含有效私钥。".to_string())?;

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS 协议版本初始化失败: {e}"))?;

    let server_cfg = if !ca_file.is_empty() {
        let ca_bytes =
            fs::read(ca_file).map_err(|e| format!("无法读取 ca_file '{ca_file}': {e}"))?;
        let mut ca_cursor = std::io::Cursor::new(ca_bytes);
        let mut roots = RootCertStore::empty();
        for cert in rustls_pemfile::certs(&mut ca_cursor) {
            let der = cert.map_err(|e| format!("解析 ca_file PEM 失败: {e}"))?;
            roots
                .add(der)
                .map_err(|e| format!("加载客户端 CA 证书失败: {e}"))?;
        }
        let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
            .build()
            .map_err(|e| format!("初始化 mTLS 客户端校验器失败: {e}"))?;
        builder
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .map_err(|e| format!("构建 mTLS ServerConfig 失败: {e}"))?
    } else {
        builder
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("构建 TLS ServerConfig 失败: {e}"))?
    };

    Ok(Arc::new(server_cfg))
}

/// Checks whether the HTTP `Host` header matches the bound listen address and port.
pub fn is_valid_host_header(host_header: &str, listen_ip: IpAddr, port: u16) -> bool {
    let h = host_header.trim().to_ascii_lowercase();
    let expected_ip = match listen_ip {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    if h == expected_ip {
        return true;
    }
    if listen_ip.is_loopback() && h == format!("localhost:{port}") {
        return true;
    }
    false
}

/// Checks whether an optional `Origin` header matches the listening scheme, host, and port.
pub fn is_valid_origin_header(
    origin_header: &str,
    listen_ip: IpAddr,
    port: u16,
    use_tls: bool,
) -> bool {
    let Ok(parsed) = Url::parse(origin_header.trim()) else {
        return false;
    };
    let expected_scheme = if use_tls { "https" } else { "http" };
    if parsed.scheme() != expected_scheme {
        return false;
    }
    if parsed.port_or_known_default() != Some(port) {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host_clean = host.trim_start_matches('[').trim_end_matches(']');
    if host_clean.parse::<IpAddr>().ok() == Some(listen_ip) {
        return true;
    }
    listen_ip.is_loopback() && host_clean.eq_ignore_ascii_case("localhost")
}

/// Constant-time verification of `Authorization: Bearer <token>`.
pub fn verify_bearer_token(auth_header: Option<&str>, expected_token: &[u8]) -> bool {
    let Some(raw) = auth_header else {
        return false;
    };
    let Some(token) = raw.trim().strip_prefix("Bearer ") else {
        return false;
    };
    let candidate = token.trim().as_bytes();
    if candidate.len() != expected_token.len() {
        return false;
    }
    candidate.ct_eq(expected_token).into()
}

/// Sliding-window per-minute rate limiter.
pub struct SlidingRateLimiter {
    max_per_window: usize,
    window: Duration,
    stamps: Mutex<VecDeque<Instant>>,
}

impl SlidingRateLimiter {
    pub fn new(max_per_minute: usize) -> Self {
        Self {
            max_per_window: max_per_minute.max(1),
            window: Duration::from_secs(60),
            stamps: Mutex::new(VecDeque::with_capacity(max_per_minute.min(256))),
        }
    }

    pub fn allow(&self) -> bool {
        let now = Instant::now();
        let mut guard = self.stamps.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(&front) = guard.front() {
            if now.duration_since(front) >= self.window {
                guard.pop_front();
            } else {
                break;
            }
        }
        if guard.len() >= self.max_per_window {
            return false;
        }
        guard.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ip_literals_token_length_and_tls_policy() {
        assert!(parse_concrete_ip("0.0.0.0", "listen_host").is_err());
        assert!(parse_concrete_ip("::", "listen_host").is_err());
        assert!(parse_concrete_ip("localhost", "listen_host").is_err());
        assert!(parse_concrete_ip("192.168.1.0/24", "allowed_agent_ip").is_err());
        assert!(parse_concrete_ip("127.0.0.1", "listen_host").is_ok());

        let mut cfg = McpServerConfig {
            auth_token: "short".to_string(),
            ..McpServerConfig::default()
        };
        assert!(cfg.validate().is_err());

        cfg.auth_token = "a".repeat(32);
        assert!(cfg.validate().is_ok());

        // Non-loopback without TLS or allow_insecure_http is rejected
        cfg.listen_host = "192.168.1.10".to_string();
        assert!(cfg.validate().is_err());
        cfg.allow_insecure_http = true;
        assert!(cfg.validate().is_ok());

        // Half-configured TLS is rejected
        cfg.cert_file = "cert.pem".to_string();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn host_origin_and_constant_time_bearer_checks() {
        let ip: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(is_valid_host_header("127.0.0.1:8765", ip, 8765));
        assert!(is_valid_host_header("localhost:8765", ip, 8765));
        assert!(!is_valid_host_header("evil.com:8765", ip, 8765));

        assert!(is_valid_origin_header(
            "http://127.0.0.1:8765",
            ip,
            8765,
            false
        ));
        assert!(is_valid_origin_header(
            "http://localhost:8765",
            ip,
            8765,
            false
        ));
        assert!(!is_valid_origin_header(
            "https://localhost:8765",
            ip,
            8765,
            false
        ));
        assert!(!is_valid_origin_header(
            "http://evil.com:8765",
            ip,
            8765,
            false
        ));

        let tok = b"0123456789abcdef0123456789abcdef";
        assert!(verify_bearer_token(
            Some("Bearer 0123456789abcdef0123456789abcdef"),
            tok
        ));
        assert!(!verify_bearer_token(Some("Bearer wrong"), tok));
        assert!(!verify_bearer_token(None, tok));
    }
}

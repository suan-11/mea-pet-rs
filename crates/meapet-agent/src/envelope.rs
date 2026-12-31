//! Agent Link v1 fixed message envelope validation & safe field extraction.
//!
//! Strictly implements `docs/agent-link-v1.md` §2, §4, §7.2.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const AGENT_LINK_VERSION: &str = "1.0";
pub const MAX_EXTENSIONS_BYTES: usize = 64 * 1024;
pub const MAX_ID_CHARS: usize = 256;
pub const MAX_METRIC_VALUE: u64 = 1_000_000_000_000; // 10^12
pub const OUT_OF_TURN_STATUS_CAP: usize = 16;

/// Fixed Agent Link v1 JSON envelope (`docs/agent-link-v1.md` §2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentEnvelope {
    pub version: String,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub reply_to: String,
    pub payload: Map<String, Value>,
    #[serde(default)]
    pub extensions: Map<String, Value>,
}

impl AgentEnvelope {
    pub fn new(
        msg_type: impl Into<String>,
        id: impl Into<String>,
        session_id: impl Into<String>,
        reply_to: impl Into<String>,
        payload: Map<String, Value>,
        extensions: Map<String, Value>,
    ) -> Self {
        Self {
            version: AGENT_LINK_VERSION.to_string(),
            msg_type: msg_type.into(),
            id: id.into(),
            session_id: session_id.into(),
            reply_to: reply_to.into(),
            payload,
            extensions,
        }
    }

    /// Validates version (major == 1), dotted lowercase type, bounded id, and namespaced extensions <= 64 KiB.
    pub fn validate(&self) -> Result<(), String> {
        let major = parse_major_version(&self.version)
            .ok_or_else(|| format!("invalid version '{}'", self.version))?;
        if major != 1 {
            return Err(format!("unsupported major version {major} (expected 1)"));
        }
        if !is_valid_message_type(&self.msg_type) {
            return Err(format!("invalid message type '{}'", self.msg_type));
        }
        if self.id.is_empty()
            || self.id.chars().count() > MAX_ID_CHARS
            || self.id.contains('\n')
            || self.id.contains('\r')
            || self.id.contains('\0')
        {
            return Err("invalid envelope id".to_string());
        }
        validate_extensions(&self.extensions)?;
        Ok(())
    }

    /// Returns `true` if `payload.required_extensions` declares any extension (v1 accepts none).
    pub fn has_unsupported_required_extensions(&self) -> bool {
        self.payload
            .get("required_extensions")
            .and_then(Value::as_array)
            .map(|arr| !arr.is_empty())
            .unwrap_or(false)
    }

    pub fn is_payload_required(&self) -> bool {
        self.payload
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

pub fn parse_major_version(ver: &str) -> Option<u32> {
    let (maj, min) = ver.split_once('.')?;
    if maj.is_empty() || min.is_empty() {
        return None;
    }
    if !maj.chars().all(|c| c.is_ascii_digit()) || !min.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    maj.parse::<u32>().ok()
}

pub fn is_valid_message_type(t: &str) -> bool {
    if !t.contains('.') || t.starts_with('.') || t.ends_with('.') {
        return false;
    }
    t.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_')
}

/// Validates that all extension keys are namespaced (`vendor.key`) and total encoded size <= 64 KiB.
pub fn validate_extensions(ext: &Map<String, Value>) -> Result<(), String> {
    for key in ext.keys() {
        let Some((ns, name)) = key.split_once('.') else {
            return Err(format!(
                "extension key '{key}' must be namespaced (e.g. vendor.key)"
            ));
        };
        if ns.is_empty() || name.is_empty() {
            return Err(format!("extension key '{key}' has empty namespace or key"));
        }
    }
    let encoded_len = serde_json::to_vec(ext)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    if encoded_len > MAX_EXTENSIONS_BYTES {
        return Err(format!("extensions size {encoded_len} exceeds 64 KiB cap"));
    }
    Ok(())
}

/// Safe `chat.tool_status` payload strictly conforming to `docs/agent-link-v1.md` §7.2.
///
/// Ignores `thought`, `args`, `progress`, tool names, and `cost_cny`.
/// Only accepts non-negative numbers <= 10^12 (rounding floats) for `call_index`, `elapsed_ms`, `tokens`;
/// invalid values are treated as `None` without dropping the status event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeToolStatus {
    pub state: String,
    pub safe_text: String,
    pub call_index: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub tokens: Option<u64>,
}

fn parse_safe_metric(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if v.is_boolean() || v.is_string() || v.is_null() {
        return None;
    }
    if let Some(u) = v.as_u64() {
        return (u <= MAX_METRIC_VALUE).then_some(u);
    }
    if let Some(i) = v.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_METRIC_VALUE).then_some(i as u64);
    }
    if let Some(f) = v.as_f64() {
        if !f.is_finite() || f < 0.0 {
            return None;
        }
        let rounded = f.round();
        if rounded > MAX_METRIC_VALUE as f64 {
            return None;
        }
        return Some(rounded as u64);
    }
    None
}

impl SafeToolStatus {
    pub fn from_payload(payload: &Map<String, Value>) -> Option<Self> {
        let state = payload
            .get("state")
            .and_then(Value::as_str)?
            .trim()
            .to_string();
        let safe_text = payload
            .get("safe_text")
            .and_then(Value::as_str)?
            .trim()
            .to_string();
        if state.is_empty() || safe_text.is_empty() {
            return None;
        }
        Some(Self {
            state,
            safe_text,
            call_index: parse_safe_metric(payload.get("call_index")),
            elapsed_ms: parse_safe_metric(payload.get("elapsed_ms")),
            tokens: parse_safe_metric(payload.get("tokens")),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn validates_envelope_version_extensions_and_safe_tool_status() {
        let mut ext = Map::new();
        ext.insert("acme.trace".to_string(), json!({"enabled": true}));
        let env = AgentEnvelope::new("chat.submit", "turn-1", "sess-1", "", Map::new(), ext);
        assert!(env.validate().is_ok());

        let mut bad_ext = Map::new();
        bad_ext.insert("trace".to_string(), json!(true));
        let bad = AgentEnvelope::new("chat.submit", "turn-1", "sess-1", "", Map::new(), bad_ext);
        assert!(bad.validate().is_err());

        let mut v2 = AgentEnvelope::new(
            "chat.submit",
            "turn-1",
            "sess-1",
            "",
            Map::new(),
            Map::new(),
        );
        v2.version = "2.0".to_string();
        assert!(v2.validate().is_err());

        let payload = json!({
            "state": "started",
            "safe_text": "正在调用外部工具。",
            "call_index": 2,
            "elapsed_ms": 1450.6,
            "tokens": -5,
            "thought": "should be ignored",
            "args": {"secret": "hidden"}
        })
        .as_object()
        .unwrap()
        .clone();
        let parsed = SafeToolStatus::from_payload(&payload).unwrap();
        assert_eq!(parsed.call_index, Some(2));
        assert_eq!(parsed.elapsed_ms, Some(1451));
        assert_eq!(parsed.tokens, None);
    }
}

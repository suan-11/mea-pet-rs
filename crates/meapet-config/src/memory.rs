//! Memory v2 configuration (`ConfigV2.memory`): sleep-time consolidation, optional embeddings,
//! retrieval budgets, and OneBot owner private scope allowlist.

use serde::{Deserialize, Serialize};

use crate::env::{redact_secret_for_display, resolve_env};

fn default_true() -> bool {
    true
}

fn default_idle_minutes() -> u32 {
    10
}

fn default_min_messages() -> usize {
    4
}

fn default_max_batch_messages() -> usize {
    24
}

fn default_timeout_seconds() -> u64 {
    60
}

fn default_embed_timeout_seconds() -> u64 {
    30
}

fn default_embed_protocol() -> String {
    "openai".to_string()
}

fn default_embed_model() -> String {
    "text-embedding-3-small".to_string()
}

fn default_max_memories() -> usize {
    6
}

fn default_max_lorebook() -> usize {
    3
}

fn default_core_profile_max_chars() -> usize {
    1000
}

fn default_recent_turns() -> usize {
    10
}

fn default_protocol() -> String {
    "openai_chat".to_string()
}

/// Optional cheaper / local model override dedicated to background Sleep-time Consolidation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryModelOverride {
    #[serde(default)]
    pub enabled: bool,
    /// `openai_chat` | `openai_responses` | `anthropic_messages` | `ollama_chat`
    #[serde(default = "default_protocol")]
    pub protocol: String,
    #[serde(default)]
    pub api_base: String,
    /// May hold `$ENV_VAR` or `${ENV_VAR}` placeholder (never expanded on save).
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default)]
    pub ca_file: String,
}

impl Default for MemoryModelOverride {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: default_protocol(),
            api_base: String::new(),
            api_key: String::new(),
            model: String::new(),
            timeout_seconds: default_timeout_seconds(),
            verify_tls: true,
            ca_file: String::new(),
        }
    }
}

impl MemoryModelOverride {
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }

    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.api_key = redact_secret_for_display(&copy.api_key);
        copy
    }
}

/// Background Sleep-time Consolidation scheduler settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SleepConsolidationConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Idle minutes after last message before consolidating unconsolidated chats.
    #[serde(default = "default_idle_minutes")]
    pub idle_minutes: u32,
    /// Minimum unconsolidated messages required for idle-triggered consolidation.
    #[serde(default = "default_min_messages")]
    pub min_messages: usize,
    /// Maximum messages processed in one consolidation batch (also triggers eager batching).
    #[serde(default = "default_max_batch_messages")]
    pub max_batch_messages: usize,
    /// Optional independent cheaper/local model (when disabled/empty, reuses `llm.direct`).
    #[serde(default)]
    pub model_override: MemoryModelOverride,
}

impl Default for SleepConsolidationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            idle_minutes: default_idle_minutes(),
            min_messages: default_min_messages(),
            max_batch_messages: default_max_batch_messages(),
            model_override: MemoryModelOverride::default(),
        }
    }
}

impl SleepConsolidationConfig {
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.model_override = copy.model_override.redacted();
        copy
    }
}

/// Optional dense vector embedding client configuration for hybrid RRF retrieval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryEmbeddingConfig {
    #[serde(default)]
    pub enabled: bool,
    /// `"openai"` (`/v1/embeddings`) or `"ollama"` (`/api/embed`)
    #[serde(default = "default_embed_protocol")]
    pub protocol: String,
    /// When empty, falls back to `llm.direct.api_base`.
    #[serde(default)]
    pub api_base: String,
    /// May hold `$ENV_VAR`; when empty, falls back to `llm.direct.api_key`.
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_embed_model")]
    pub model: String,
    #[serde(default = "default_embed_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default)]
    pub ca_file: String,
}

impl Default for MemoryEmbeddingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            protocol: default_embed_protocol(),
            api_base: String::new(),
            api_key: String::new(),
            model: default_embed_model(),
            timeout_seconds: default_embed_timeout_seconds(),
            verify_tls: true,
            ca_file: String::new(),
        }
    }
}

impl MemoryEmbeddingConfig {
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }

    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.api_key = redact_secret_for_display(&copy.api_key);
        copy
    }
}

/// Prompt budget & retrieval tuning for Direct mode context construction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryRetrievalConfig {
    #[serde(default = "default_max_memories")]
    pub max_memories: usize,
    #[serde(default = "default_max_lorebook")]
    pub max_lorebook: usize,
    #[serde(default = "default_core_profile_max_chars")]
    pub core_profile_max_chars: usize,
    #[serde(default = "default_recent_turns")]
    pub recent_turns: usize,
    #[serde(default = "default_true")]
    pub include_diaries: bool,
    #[serde(default = "default_true")]
    pub include_foresights: bool,
}

impl Default for MemoryRetrievalConfig {
    fn default() -> Self {
        Self {
            max_memories: default_max_memories(),
            max_lorebook: default_max_lorebook(),
            core_profile_max_chars: default_core_profile_max_chars(),
            recent_turns: default_recent_turns(),
            include_diaries: true,
            include_foresights: true,
        }
    }
}

/// Top-level Memory v2 configuration section inside `ConfigV2`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// Master switch for Direct-mode Memory v2 engine (Agent mode never injects local memory).
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sleep_consolidation: SleepConsolidationConfig,
    #[serde(default)]
    pub embedding: MemoryEmbeddingConfig,
    #[serde(default)]
    pub retrieval: MemoryRetrievalConfig,
    /// QQ private user IDs treated as belonging to the owner's private memory domain (`owner`).
    /// All QQ group chats and non-listed QQ private chats are strictly isolated.
    #[serde(default)]
    pub owner_onebot_user_ids: Vec<String>,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sleep_consolidation: SleepConsolidationConfig::default(),
            embedding: MemoryEmbeddingConfig::default(),
            retrieval: MemoryRetrievalConfig::default(),
            owner_onebot_user_ids: Vec::new(),
        }
    }
}

impl MemoryConfig {
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.sleep_consolidation = copy.sleep_consolidation.redacted();
        copy.embedding = copy.embedding.redacted();
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_config_defaults_and_redaction() {
        let mut cfg = MemoryConfig::default();
        assert!(cfg.enabled);
        assert!(cfg.sleep_consolidation.enabled);
        assert_eq!(cfg.sleep_consolidation.idle_minutes, 10);
        assert_eq!(cfg.retrieval.core_profile_max_chars, 1000);
        assert!(!cfg.embedding.enabled);

        cfg.sleep_consolidation.model_override.api_key = "sk-plain-secret-12345".into();
        cfg.embedding.api_key = "$EMBED_API_KEY".into();
        let red = cfg.redacted();
        assert!(!red
            .sleep_consolidation
            .model_override
            .api_key
            .contains("plain-secret"));
        assert_eq!(red.embedding.api_key, "$EMBED_API_KEY");
    }
}

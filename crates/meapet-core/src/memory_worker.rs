//! Background Sleep-time Consolidation worker & optional Embedding helper for Direct mode.
//!
//! Strictly isolated from foreground dialogue latency:
//! - Foreground query embedding has a tight 2s best-effort timeout and silently falls back to FTS5.
//! - Background consolidation uses an atomic CAS guard so at most one consolidation runs at a time,
//!   skips when `busy` is true or `llm.mode != "direct"`, and retries safely on transient LLM errors.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use meapet_config::ConfigV2;
use meapet_direct::{
    CanonicalChatRequest, CanonicalMessage, DirectClient, DirectClientConfig, DirectProtocol,
    EmbeddingClient, EmbeddingClientConfig, EmbeddingProtocol,
};
use meapet_memory::{
    parse_consolidation_output, unix_now_f64, ConsolidationApplyReport, MemoryScope, MemoryStore,
};
use tokio_util::sync::CancellationToken;

struct AtomicFlagGuard<'a>(&'a AtomicBool);

impl Drop for AtomicFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn uses_override(cfg: &ConfigV2) -> bool {
    let ov = &cfg.memory.sleep_consolidation.model_override;
    ov.enabled && !ov.api_base.trim().is_empty() && !ov.model.trim().is_empty()
}

/// Builds the Direct LLM client used for background Sleep-time Consolidation.
/// Uses `cfg.memory.sleep_consolidation.model_override` when enabled and configured,
/// otherwise cleanly reuses `cfg.llm.direct`.
pub fn build_consolidation_client(cfg: &ConfigV2) -> Result<(DirectClient, String), String> {
    let ov = &cfg.memory.sleep_consolidation.model_override;
    if uses_override(cfg) {
        let protocol =
            DirectProtocol::parse(&ov.protocol).map_err(|e| e.safe_message)?;
        let mut c = DirectClientConfig::new(protocol, &ov.api_base, ov.resolved_api_key())
            .map_err(|e| e.safe_message)?;
        c.timeout_seconds = ov.timeout_seconds.max(10);
        c.verify_tls = ov.verify_tls;
        c.ca_file = ov.ca_file.clone();
        let client = DirectClient::new(c).map_err(|e| e.safe_message)?;
        Ok((client, ov.model.trim().to_string()))
    } else {
        let d = &cfg.llm.direct;
        if d.model.trim().is_empty() {
            return Err("请先选择或填写模型名。".into());
        }
        let protocol =
            DirectProtocol::parse(&d.protocol).map_err(|e| e.safe_message)?;
        let mut c = DirectClientConfig::new(protocol, &d.api_base, d.resolved_api_key())
            .map_err(|e| e.safe_message)?;
        c.timeout_seconds = d.timeout_seconds.max(15);
        c.verify_tls = d.verify_tls;
        c.ca_file = d.ca_file.clone();
        c.extra_headers = d.extra_headers.clone();
        let client = DirectClient::new(c).map_err(|e| e.safe_message)?;
        Ok((client, d.model.trim().to_string()))
    }
}

/// Resolves `(base, api_key, protocol)` for the optional Embedding client.
/// Never leaks `llm.direct.api_key` to a distinct `memory.embedding.api_base` host or Ollama.
fn resolve_embedding_endpoint(cfg: &ConfigV2) -> Option<(String, String, EmbeddingProtocol)> {
    let emb = &cfg.memory.embedding;
    if !emb.enabled || emb.model.trim().is_empty() {
        return None;
    }
    let protocol = EmbeddingProtocol::parse(&emb.protocol);
    let inherited_base = emb.api_base.trim().is_empty();
    let base = if inherited_base {
        cfg.llm.direct.api_base.trim()
    } else {
        emb.api_base.trim()
    };
    if base.is_empty() {
        return None;
    }
    let key = if !emb.api_key.trim().is_empty() {
        emb.resolved_api_key()
    } else if inherited_base && protocol != EmbeddingProtocol::Ollama {
        cfg.llm.direct.resolved_api_key()
    } else {
        String::new()
    };
    Some((base.to_string(), key, protocol))
}

/// Builds an optional Embedding client when `cfg.memory.embedding.enabled` is true.
pub fn build_embedding_client(cfg: &ConfigV2) -> Option<(EmbeddingClient, String)> {
    let emb = &cfg.memory.embedding;
    let (base, key, protocol) = resolve_embedding_endpoint(cfg)?;
    let mut c = EmbeddingClientConfig::new(protocol, &base, key, emb.model.trim()).ok()?;
    c.timeout_seconds = emb.timeout_seconds.max(5);
    c.verify_tls = emb.verify_tls;
    c.ca_file = emb.ca_file.clone();
    let client = EmbeddingClient::new(c).ok()?;
    Some((client, emb.model.trim().to_string()))
}

/// Best-effort query embedding with a strict 2-second foreground timeout.
/// Any failure silently falls back to SQLite FTS5 BM25 retrieval so dialogue latency is never harmed.
pub async fn embed_query_best_effort(
    cfg: &ConfigV2,
    query: &str,
    cancel: CancellationToken,
) -> Option<(String, Vec<f32>)> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (client, model_name) = build_embedding_client(cfg)?;
    let input = vec![trimmed.chars().take(512).collect::<String>()];
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        client.embed_texts(&input, cancel),
    )
    .await;
    match res {
        Ok(Ok(mut vecs)) if !vecs.is_empty() => Some((model_name, vecs.remove(0))),
        _ => None,
    }
}

/// Backfills dense embeddings for newly consolidated memories plus up to 20 older un-embedded rows.
pub async fn backfill_embeddings_best_effort(
    memory: &Arc<MemoryStore>,
    cfg: &ConfigV2,
    priority_items: &[(i64, String)],
    cancel: CancellationToken,
) -> usize {
    let Some((client, model_name)) = build_embedding_client(cfg) else {
        return 0;
    };

    let mut targets: Vec<(i64, String)> = priority_items.to_vec();
    if let Ok(extra) = memory.list_memories_needing_embedding(&model_name, 20) {
        for item in extra {
            if !targets.iter().any(|(id, _)| *id == item.0) {
                targets.push(item);
            }
        }
    }
    if targets.is_empty() {
        return 0;
    }

    let mut stored = 0usize;
    for chunk in targets.chunks(16) {
        if cancel.is_cancelled() {
            break;
        }
        let texts: Vec<String> = chunk
            .iter()
            .map(|(_, c)| c.chars().take(1000).collect())
            .collect();
        match client.embed_texts(&texts, cancel.clone()).await {
            Ok(vectors) => {
                for ((mid, _), vec) in chunk.iter().zip(vectors.iter()) {
                    if memory
                        .set_memory_dense_embedding(*mid, &model_name, vec)
                        .unwrap_or(false)
                    {
                        stored += 1;
                    }
                }
            }
            Err(_) => break,
        }
    }
    stored
}

/// Runs a single consolidation batch for `scope`.
pub async fn run_consolidation_for_scope(
    memory: &Arc<MemoryStore>,
    cfg: &ConfigV2,
    scope: &MemoryScope,
    cancel: CancellationToken,
) -> Result<Option<ConsolidationApplyReport>, String> {
    let max_batch = cfg.memory.sleep_consolidation.max_batch_messages.clamp(2, 100);
    let Some(batch) = memory.load_pending_consolidation_batch(scope, max_batch)? else {
        return Ok(None);
    };

    let started_at = unix_now_f64();
    let (client, model_name) = build_consolidation_client(cfg)?;
    let (system_prompt, user_prompt) =
        memory.build_consolidation_prompts(&batch, &cfg.character.name)?;

    let mut req = CanonicalChatRequest::new(
        model_name.clone(),
        vec![
            CanonicalMessage::text("system", system_prompt),
            CanonicalMessage::text("user", user_prompt),
        ],
    );
    req.stream = false;
    req.temperature = 0.2;
    req.max_tokens = 2048;
    if !uses_override(cfg) {
        crate::provider::apply_model_limits(&cfg.llm.direct, &mut req);
    }

    let raw_text = match client.complete_text(&req, cancel.clone()).await {
        Ok(text) => text,
        Err(err) => {
            memory.record_consolidation_failure(
                &batch,
                &model_name,
                started_at,
                &err.safe_message,
            );
            return Err(err.safe_message);
        }
    };

    let parsed = match parse_consolidation_output(&raw_text) {
        Ok(out) => out,
        Err(err) => {
            memory.record_consolidation_failure(&batch, &model_name, started_at, &err);
            return Err(err);
        }
    };

    let (report, need_embed) = memory.apply_consolidation_output(
        &batch,
        &parsed,
        &model_name,
        cfg.memory.retrieval.core_profile_max_chars,
        started_at,
    )?;

    let _ = backfill_embeddings_best_effort(memory, cfg, &need_embed, cancel).await;
    Ok(Some(report))
}

/// Periodic background tick: checks idle/batch thresholds and consolidates ready scopes.
pub async fn run_sleep_consolidation_tick(
    memory: &Arc<MemoryStore>,
    cfg: &ConfigV2,
    busy: &AtomicBool,
    running: &AtomicBool,
    cancel: CancellationToken,
) -> Vec<ConsolidationApplyReport> {
    if cfg.llm.mode != "direct"
        || !cfg.memory.enabled
        || !cfg.memory.sleep_consolidation.enabled
        || busy.load(Ordering::Acquire)
    {
        return Vec::new();
    }
    if running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Vec::new();
    }
    let _guard = AtomicFlagGuard(running);

    let sc = &cfg.memory.sleep_consolidation;
    let ready_scopes = match memory.find_ready_consolidation_scopes(
        (sc.idle_minutes as f64) * 60.0,
        sc.min_messages.max(1),
        sc.max_batch_messages.max(4),
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };

    let mut reports = Vec::new();
    for scope_str in ready_scopes {
        if cancel.is_cancelled() || busy.load(Ordering::Acquire) {
            break;
        }
        let scope = MemoryScope::parse(&scope_str);
        if let Ok(Some(rep)) = run_consolidation_for_scope(memory, cfg, &scope, cancel.clone()).await
        {
            reports.push(rep);
        }
    }
    reports
}

/// Manual panel trigger: immediately consolidates unconsolidated messages for `scope_opt`
/// (or all scopes with pending messages when `scope_opt` is `None`), ignoring idle timers.
pub async fn trigger_consolidation_now(
    memory: &Arc<MemoryStore>,
    cfg: &ConfigV2,
    scope_opt: Option<&str>,
    running: &AtomicBool,
    cancel: CancellationToken,
) -> Result<Vec<ConsolidationApplyReport>, String> {
    if cfg.llm.mode != "direct" {
        return Err("仅 Direct 直连模式启用本地记忆睡眠期整理。".to_string());
    }
    if !cfg.memory.enabled {
        return Err("本地记忆系统当前已关闭。".to_string());
    }
    if running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err("后台正在整理记忆，请稍候再试。".to_string());
    }
    let _guard = AtomicFlagGuard(running);

    let scopes: Vec<MemoryScope> = if let Some(raw) = scope_opt.filter(|s| !s.trim().is_empty()) {
        vec![MemoryScope::parse(raw)]
    } else {
        memory
            .find_ready_consolidation_scopes(0.0, 1, 0)?
            .into_iter()
            .map(|s| MemoryScope::parse(&s))
            .collect()
    };

    let mut reports = Vec::new();
    for scope in scopes {
        if cancel.is_cancelled() {
            break;
        }
        if let Some(rep) = run_consolidation_for_scope(memory, cfg, &scope, cancel.clone()).await? {
            reports.push(rep);
        }
    }
    Ok(reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedding_key_does_not_leak_main_llm_key_to_distinct_host_or_ollama() {
        let mut cfg = ConfigV2::default();
        cfg.llm.direct.api_base = "https://api.openai.com/v1".to_string();
        cfg.llm.direct.api_key = "sk-main-llm-secret".to_string();
        cfg.memory.embedding.enabled = true;
        cfg.memory.embedding.model = "text-embedding-3-small".to_string();

        // 1. Same host (emb.api_base empty) + OpenAI -> inherits main LLM key
        cfg.memory.embedding.protocol = "openai".to_string();
        cfg.memory.embedding.api_base.clear();
        cfg.memory.embedding.api_key.clear();
        let (base, key, proto) = resolve_embedding_endpoint(&cfg).unwrap();
        assert_eq!(base, "https://api.openai.com/v1");
        assert_eq!(key, "sk-main-llm-secret");
        assert_eq!(proto, EmbeddingProtocol::Openai);

        // 2. Distinct host (custom emb.api_base) + empty emb.api_key -> NEVER leaks main LLM key
        cfg.memory.embedding.api_base = "http://127.0.0.1:11434/v1".to_string();
        let (base, key, _) = resolve_embedding_endpoint(&cfg).unwrap();
        assert_eq!(base, "http://127.0.0.1:11434/v1");
        assert!(key.is_empty(), "must not leak main LLM key to distinct host");

        // 3. Ollama protocol even with empty emb.api_base -> NEVER leaks main LLM key
        cfg.memory.embedding.protocol = "ollama".to_string();
        cfg.memory.embedding.api_base.clear();
        let (_, key, proto) = resolve_embedding_endpoint(&cfg).unwrap();
        assert_eq!(proto, EmbeddingProtocol::Ollama);
        assert!(key.is_empty(), "must not leak main LLM key to Ollama");
    }
}

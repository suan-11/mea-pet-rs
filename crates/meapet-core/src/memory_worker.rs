//! Background Sleep-time Consolidation worker & optional Embedding helper for Direct mode.
//!
//! Strictly isolated from foreground dialogue latency:
//! - Foreground query embedding has a tight 2s best-effort timeout and silently falls back to FTS5.
//! - Background consolidation uses an atomic CAS guard so at most one consolidation runs at a time,
//!   skips when `busy` is true or `llm.mode != "direct"`, and retries safely on transient LLM errors.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use meapet_config::{
    router::{Choice, Model, Use},
    ConfigV2,
};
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
/// Enforces global `local_only` without requiring duplicate model-pool registration.
pub fn build_embedding_client(cfg: &ConfigV2) -> Option<(EmbeddingClient, String)> {
    let emb = &cfg.memory.embedding;
    let (base, key, protocol) = resolve_embedding_endpoint(cfg)?;
    if (cfg.model_router.local_only || cfg.model_router.default_choice.local_only)
        && !meapet_config::router::loopback(&base)
    {
        return None;
    }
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
    let res =
        tokio::time::timeout(Duration::from_secs(2), client.embed_texts(&input, cancel)).await;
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

/// Any authorized chat model (local or cloud) may handle enabled sleep consolidation,
/// still honoring `local_only`, `free_mode`, and capability disablement via `model_router.rank`.
pub(super) fn consolidation_rank(cfg: &ConfigV2, m: &Model, choice: &Choice) -> Option<u8> {
    let sc = &cfg.memory.sleep_consolidation;
    let ov = &sc.model_override;
    if !cfg.memory.enabled
        || cfg.llm.mode != "direct"
        || (ov.enabled && !m.matches(&ov.protocol, &ov.api_base, &ov.model))
    {
        return None;
    }
    let r = &cfg.model_router;
    r.rank(m, Use::Memory, choice).or_else(|| {
        if sc.enabled {
            r.rank(m, Use::Chat, choice)
        } else {
            None
        }
    })
}

fn direct_override_client(cfg: &ConfigV2) -> Result<Option<(DirectClient, String)>, String> {
    let ov = &cfg.memory.sleep_consolidation.model_override;
    if !ov.enabled {
        return Ok(None);
    }
    if !cfg.memory.enabled {
        return Err("记忆整理未执行，本地记忆已关闭。未发送记忆。".into());
    }
    if cfg.llm.mode != "direct" {
        return Err("记忆整理未执行，请先切换至直连模式。未发送记忆。".into());
    }
    // If a matching entry exists in the model pool, let model_router::select apply its
    // explicit enablement, billing, and context policies.
    if cfg
        .model_router
        .models
        .iter()
        .any(|m| m.matches(&ov.protocol, &ov.api_base, &ov.model))
    {
        return Ok(None);
    }
    let base = ov.api_base.trim();
    let model = ov.model.trim();
    if base.is_empty() || model.is_empty() {
        return Err("专用记忆模型未填写服务地址或模型名称。未发送记忆。".into());
    }
    let is_local = meapet_config::router::loopback(base);
    if (cfg.model_router.local_only || cfg.model_router.default_choice.local_only) && !is_local {
        return Err("专用记忆模型未执行，仅本机模式已阻止外部服务。未发送记忆。".into());
    }
    if !ov.verify_tls && !is_local {
        return Err("专用记忆模型的云端地址必须启用 TLS 校验。未发送记忆。".into());
    }
    let proto = DirectProtocol::parse(&ov.protocol)
        .map_err(|_| "专用记忆模型协议无效。未发送记忆。".to_string())?;
    let mut c = DirectClientConfig::new(proto, base, ov.resolved_api_key())
        .map_err(|e| format!("专用记忆模型配置无效：{}未发送记忆。", e.safe_message))?;
    c.timeout_seconds = ov.timeout_seconds.max(5);
    c.verify_tls = ov.verify_tls;
    c.ca_file = ov.ca_file.clone();
    let client = DirectClient::new(c)
        .map_err(|e| {
            format!(
                "专用记忆模型客户端初始化失败：{}未发送记忆。",
                e.safe_message
            )
        })?
        .single_attempt();
    Ok(Some((client, model.to_string())))
}

fn consolidation_choice(cfg: &ConfigV2) -> Result<Choice, String> {
    let r = &cfg.model_router;
    // Keep all cost and privacy restrictions, but a chat-only model lock
    // cannot replace the dedicated memory service.
    let mut choice = Choice {
        local_only: r.default_choice.local_only,
        free_mode: r.default_choice.free_mode,
        ..Choice::default()
    };
    let ov = &cfg.memory.sleep_consolidation.model_override;
    if ov.enabled {
        if let Some(model) = r
            .models
            .iter()
            .filter(|m| m.matches(&ov.protocol, &ov.api_base, &ov.model))
            .min_by_key(|m| !m.uses.contains(&Use::Memory))
        {
            choice.model = model.id.clone();
        }
    }
    Ok(choice)
}

pub(super) fn consolidation_refusal(cfg: &ConfigV2, choice: &Choice, tokens: usize) -> String {
    let selected = || {
        cfg.model_router
            .models
            .iter()
            .filter(|m| choice.model.is_empty() || m.id == choice.model)
    };
    let label = if choice.model.is_empty() {
        "记忆整理"
    } else {
        "专用记忆模型"
    };
    let reason = if !cfg.memory.enabled {
        "本地记忆已关闭。"
    } else if cfg.llm.mode != "direct" {
        "请先切换至直连模式。"
    } else if selected().any(|m| {
        consolidation_rank(cfg, m, choice).is_some() && tokens > m.context_ceiling() as usize
    }) {
        return format!("{label}的上下文不足，本批至少需要 {tokens} 个词元。请减少单批整理条数或增加上下文。未发送记忆。");
    } else if selected()
        .any(|m| m.authorized && (m.allows_usage(Use::Memory) || m.allows_usage(Use::Chat)))
    {
        if !cfg.memory.sleep_consolidation.enabled
            && !selected().any(|m| m.authorized && m.allows_usage(Use::Memory))
        {
            "请先开启记忆整理，才能复用文字模型。"
        } else {
            "费用或隐私限制阻止了当前模型用于记忆整理。"
        }
    } else if selected().any(|m| m.authorized) {
        "模型的「文字」已关闭，请在模型池中打开。"
    } else if selected().any(|_| true) {
        "模型已停用，请在模型池中启用模型和「文字」。"
    } else {
        "没有可用的文字模型，请先添加并启用模型。"
    };
    format!("{label}未执行，{reason}未发送记忆。")
}

/// Runs a single consolidation batch for `scope`.
pub async fn run_consolidation_for_scope(
    memory: &Arc<MemoryStore>,
    cfg: &ConfigV2,
    scope: &MemoryScope,
    cancel: CancellationToken,
) -> Result<Option<ConsolidationApplyReport>, String> {
    let max_batch = cfg
        .memory
        .sleep_consolidation
        .max_batch_messages
        .clamp(2, 100);
    let Some(batch) = memory.load_pending_consolidation_batch(scope, max_batch)? else {
        return Ok(None);
    };

    let started_at = unix_now_f64();
    let (system_prompt, user_prompt) =
        memory.build_consolidation_prompts(&batch, &cfg.character.name)?;
    let messages = vec![
        CanonicalMessage::text("system", system_prompt),
        CanonicalMessage::text("user", user_prompt),
    ];
    let (client, model_name) = if let Some(direct) = direct_override_client(cfg)? {
        direct
    } else {
        let choice = consolidation_choice(cfg)?;
        let need = super::model_router::Need {
            usage: Use::Memory,
            text: "",
            choice: &choice,
            tokens: super::model_router::budget(&messages) + 2048,
            previous: None,
        };
        let selected = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("已取消记忆整理。".into()),
            result = tokio::time::timeout(Duration::from_secs(10), super::model_router::select(cfg, need)) =>
                result.map_err(|_| "记忆模型状态检查超时")??,
        };
        (selected.client, selected.entry.model)
    };
    let mut req = CanonicalChatRequest::new(model_name.clone(), messages);
    req.stream = false;
    req.temperature = 0.2;
    req.max_tokens = 2048;

    let raw_text = match client.complete_text(&req, cancel.clone()).await {
        Ok(text) => text,
        Err(err) => {
            memory.record_consolidation_failure(&batch, &model_name, started_at, &err.safe_message);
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
        if let Ok(Some(rep)) =
            run_consolidation_for_scope(memory, cfg, &scope, cancel.clone()).await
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
    fn preferences_memory_dedicated_target_never_falls_back_or_inherits_remote_chat() {
        use meapet_config::router::{Billing, Capability};
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        cfg.memory.enabled = true;
        cfg.memory.sleep_consolidation.enabled = true;
        let mut target = cfg.model_router.models[1].clone();
        target.id = "dedicated".into();
        target.billing = Billing::Free;
        target.api_base = "https://example.invalid/v1".into();
        target.uses = vec![Use::Chat];
        let ov = &mut cfg.memory.sleep_consolidation.model_override;
        ov.enabled = true;
        ov.protocol = target.protocol.clone();
        ov.api_base = target.api_base.clone();
        ov.model = target.model.clone();
        // Standalone override works directly without requiring duplicate pool registration,
        // while still enforcing global `local_only`.
        assert!(direct_override_client(&cfg).unwrap().is_some());
        cfg.model_router.local_only = true;
        assert!(direct_override_client(&cfg).is_err());
        cfg.model_router.local_only = false;

        // When present in the pool, the dedicated target never falls back to other models
        // and honors capability disablement, local_only, and free_mode.
        cfg.model_router.models.push(target.clone());
        assert!(direct_override_client(&cfg).unwrap().is_none());
        let choice = consolidation_choice(&cfg).unwrap();
        assert_eq!(choice.model, target.id);
        assert_eq!(
            consolidation_rank(&cfg, &cfg.model_router.models[0], &choice),
            None
        );
        // Enabled sleep_consolidation can use the authorized Chat target directly.
        assert_eq!(consolidation_rank(&cfg, &target, &choice), Some(1));
        target.disabled_capabilities.push(Capability::Chat);
        assert_eq!(consolidation_rank(&cfg, &target, &choice), None);
        target.disabled_capabilities.clear();
        cfg.model_router.default_choice.local_only = true;
        let local = consolidation_choice(&cfg).unwrap();
        assert_eq!(consolidation_rank(&cfg, &target, &local), None);
        cfg.model_router.default_choice.local_only = false;
        cfg.model_router.default_choice.free_mode = true;
        cfg.model_router.free_mode = false;
        target.billing = Billing::PayAsYouGo;
        let free = consolidation_choice(&cfg).unwrap();
        assert_eq!(consolidation_rank(&cfg, &target, &free), None);
    }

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
        assert!(
            key.is_empty(),
            "must not leak main LLM key to distinct host"
        );

        // 3. Ollama protocol even with empty emb.api_base -> NEVER leaks main LLM key
        cfg.memory.embedding.protocol = "ollama".to_string();
        cfg.memory.embedding.api_base.clear();
        let (_, key, proto) = resolve_embedding_endpoint(&cfg).unwrap();
        assert_eq!(proto, EmbeddingProtocol::Ollama);
        assert!(key.is_empty(), "must not leak main LLM key to Ollama");
    }
}

//! The owner's panel is the only entry point. Never register these tools in
//! the shared Agent Link / Companion MCP registry.
use super::*;
use meapet_agent::{
    chat_tools::{Intent, Step, ToolReply},
    task_service::TaskService,
};

impl AppRuntime {
    pub(super) fn task_service(&self) -> Result<Arc<TaskService>, String> {
        let service = self
            .tasks
            .get_or_init(|| {
                let dir = self
                    .config_path
                    .as_deref()
                    .and_then(Path::parent)
                    .ok_or("缺少本机数据目录")?;
                let dir = if dir.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    dir
                };
                let worker = std::env::current_exe()
                    .map_err(|_| "无法定位桌宠程序")?
                    .with_file_name(format!(
                        "meapet-skill-worker{}",
                        std::env::consts::EXE_SUFFIX
                    ));
                TaskService::with_chat_registry(
                    dir,
                    &worker,
                    meapet_addons::active_cli,
                    meapet_addons::CHAT_REGISTRY,
                )
            })
            .clone()?;
        service.set_model_wait(self.config_snapshot().llm.direct.timeout_seconds);
        Ok(service)
    }

    pub(super) fn clear_chat_access(&self) {
        if let Some(Ok(tasks)) = self.tasks.get() {
            tasks.clear_chat_access();
        }
    }

    pub(super) fn panel_skill_task(&self, request: Value) -> Result<Value, String> {
        let action = request["action"].as_str();
        if action == Some("confirm_author") {
            // A user may have turned off the model after the preview, without
            // reloading any other settings. Recheck before consuming the seal.
            let _serial = self
                .config_reload
                .try_lock()
                .map_err(|_| "模型开关正在更新，请稍后重试。")?;
            let tasks = self.task_service()?;
            if let Some((server, model, chat)) =
                tasks.pending_local_model(request["seal"].as_str().unwrap_or_default())
            {
                let cfg = self.config_snapshot();
                let choice = self
                    .routes
                    .lock()
                    .unwrap()
                    .choice(&cfg, &MemoryScope::Owner, None);
                let r = &cfg.model_router;
                let matches = |m: &meapet_config::router::Model| {
                    m.model == model
                        && match server {
                            meapet_direct::LocalWorkflowServer::Strata => m.strata(),
                            meapet_direct::LocalWorkflowServer::Ollama => {
                                m.ollama()
                                    && m.api_base.trim_end_matches('/') == "http://127.0.0.1:11434"
                            }
                        }
                };
                if (chat || r.models.iter().any(matches))
                    && !r.models.iter().any(|m| {
                        matches(m) && r.rank(m, ModelUse::SkillGeneration, &choice) == Some(0)
                    })
                {
                    return Err(
                        "本机模型或技能生成已关闭。请在模型池打开后重试，材料已保留。".into(),
                    );
                }
            }
            return tasks.dispatch(request);
        }
        if matches!(
            action,
            Some(
                "check_cli_connection"
                    | "preview_cli_connection"
                    | "confirm_cli_connection"
                    | "start_cli_handoff"
                    | "preview_cli_handoff"
                    | "confirm_chat_handoff"
                    | "confirm_cli_handoff"
            )
        ) {
            // Don't admit a vendor process in the gap between grant
            // revocation and publication of a more restrictive configuration.
            let _serial = self
                .config_reload
                .try_lock()
                .map_err(|_| "模型规则正在更新，请稍后重新核对")?;
            let cfg = self.config_snapshot();
            let routes = self.routes.lock().unwrap();
            let choice = routes.choice(&cfg, &MemoryScope::Owner, None);
            if cfg.model_router.local_only || choice.local_only {
                return Err(
                    "本机隐私规则已开启，无法启动可能联网的第三方 CLI。仍可检查安装。".into(),
                );
            }
            #[cfg(windows)]
            if matches!(
                action,
                Some(
                    "start_cli_handoff"
                        | "preview_cli_handoff"
                        | "confirm_cli_handoff"
                        | "confirm_chat_handoff"
                )
            ) {
                let model_id = request["model_id"]
                    .as_str()
                    .ok_or("请指定模型池中的本机模型")?;
                let entry = handoff_model(&cfg, &choice, model_id)
                    .ok_or("本机模型或技能生成开关已变更，请重新核对。未发出任务。")?;
                let server = if entry.strata() {
                    meapet_direct::LocalWorkflowServer::Strata
                } else {
                    meapet_direct::LocalWorkflowServer::Ollama
                };
                return self.task_service()?.dispatch_cli_handoff(
                    request,
                    &entry.id,
                    server,
                    entry.model.clone(),
                    entry.allow_load,
                );
            }
            // Serialize admission with a session privacy change. Only the
            // nonblocking reservation runs here, never hashing or CLI I/O.
            return self.task_service()?.dispatch(request);
        }
        self.task_service()?.dispatch(request)
    }

    #[allow(dead_code)]
    pub(super) async fn run_chat_tool(
        self: &Arc<Self>,
        cfg: &ConfigV2,
        choice: &Choice,
        intent: Intent,
        token: &TurnToken,
        inventory: &mut Option<meapet_agent::chat_tools::CapabilityCounts>,
    ) -> Result<ToolReply, (ErrorCategory, String)> {
        let stop = token.cancellation_token();
        let wait = Duration::from_secs(
            cfg.llm
                .direct
                .timeout_seconds
                .clamp(1, meapet_config::MODEL_REPLY_MAX_SECONDS),
        );
        // A text model lock is not a tools queue. Cost and privacy restrictions
        // still travel with every proposal and are rechecked before dispatch.
        let intent =
            intent.with_handoff_rules(cfg.model_router.local_only || choice.local_only, "");
        let rt = Arc::clone(self);
        let local = tokio::task::spawn_blocking(move || {
            let service = rt.task_service()?;
            let mut counts = None;
            let step = service.begin_chat_tool_with_counts(intent, &mut counts)?;
            Ok::<_, String>((service, step, counts))
        });
        let cancelled = || (ErrorCategory::Cancelled, "工具提议已取消。".to_owned());
        let failed = |e| (ErrorCategory::Protocol, e);
        let join_failed = |_| {
            (
                ErrorCategory::InternalError,
                "无法检查本机能力。".to_owned(),
            )
        };
        let (service, step, counts) = tokio::select! {
            biased;
            _=stop.cancelled()=>return Err(cancelled()),
            result=local=>result.map_err(join_failed)?.map_err(failed)?,
        };
        let offer = match step {
            Step::Reply(text) => {
                *inventory = counts;
                return Ok(ToolReply::plain(text));
            }
            Step::Review(reply) => return Ok(reply),
            Step::Generate(offer) => {
                use meapet_direct::LocalWorkflowServer;
                let need = model_router::Need {
                    text: "生成声明式工作流",
                    choice,
                    usage: ModelUse::SkillGeneration,
                    tokens: 4096,
                    previous: None,
                };
                let selected = tokio::select! {
                    biased;
                    _=stop.cancelled()=>return Err(cancelled()),
                    result=tokio::time::timeout(wait, model_router::select(cfg, need))=>result,
                };
                let unavailable = || {
                    Ok(ToolReply::plain(
                    "没有就绪的本机技能生成模型。请检查模型池中的启用、技能生成开关和加载状态。未发送材料，也没有改用其他工具。",
                ))
                };
                let Ok(Ok(selected)) = selected else {
                    return unavailable();
                };
                let entry = selected.entry;
                if !entry.workflow_server() {
                    return unavailable();
                }
                let server = if entry.strata() {
                    LocalWorkflowServer::Strata
                } else {
                    LocalWorkflowServer::Ollama
                };
                let cancel = stop.clone();
                let finish = tokio::task::spawn_blocking(move || {
                    if cancel.is_cancelled() {
                        return Err(cancelled());
                    }
                    service
                        .finish_generation(offer, server, entry.model, entry.allow_load)
                        .map_err(failed)
                });
                return tokio::select! {
                    biased;
                    _=stop.cancelled()=>Err(cancelled()),
                    result=finish=>result.map_err(join_failed)?,
                };
            }
            Step::Choose(offer) => offer,
        };

        // Deterministic matches work with no model installed. Only ambiguous
        // choices or the legacy skill/status planner may need one bounded call.
        let id = if let Some(id) = offer.direct_id() {
            id
        } else {
            let mut limited = cfg.clone();
            limit_tool_routes(&mut limited);
            let need = model_router::Need {
                text: offer.purpose(),
                choice,
                usage: ModelUse::ToolRouting,
                tokens: 2048,
                previous: None,
            };
            let ids = offer.ids();
            let plan = async {
                let Ok(selected) = model_router::select(&limited, need).await else {
                    // No eligible planning backend. The host can still handle
                    // one already permitted option, never a guessed substitute.
                    if ids.len() == 1 {
                        return Ok(ids[0].clone());
                    }
                    return Err((
                        ErrorCategory::Connection,
                        "有多个合适的工具，现在无法自动判断。你希望用哪一个？未发起任务。".into(),
                    ));
                };
                let result = if selected.entry.is_local() {
                    selected
                        .client
                        .local_tool_call(
                            &selected.entry.model,
                            offer.purpose(),
                            offer.function(),
                            &ids,
                            stop.clone(),
                        )
                        .await
                } else {
                    selected
                        .client
                        .routed_tool_call(
                            &selected.entry.model,
                            offer.purpose(),
                            offer.function(),
                            &ids,
                            stop.clone(),
                        )
                        .await
                };
                result.map_err(|e| (e.category, e.safe_message))
            };
            tokio::select! {
                biased;
                _=stop.cancelled()=>return Err(cancelled()),
                result=tokio::time::timeout(wait,plan)=>result
                    .map_err(|_|(ErrorCategory::Connection,"工具选择超时，没有执行或重发。".to_owned()))??,
            }
        };
        let cancel = stop.clone();
        let finish = tokio::task::spawn_blocking(move || {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            service.finish_chat_tool(offer, &id).map_err(failed)
        });
        tokio::select! {
            biased;
            _=stop.cancelled()=>Err(cancelled()),
            result=finish=>result.map_err(join_failed)?,
        }
    }
}

pub(super) fn handoff_model<'a>(
    cfg: &'a ConfigV2,
    choice: &Choice,
    id: &str,
) -> Option<&'a meapet_config::router::Model> {
    let router = &cfg.model_router;
    if !cfg!(windows) || router.local_only || choice.local_only {
        return None;
    }
    router.validate().ok()?;
    router.models.iter().find(|m| {
        m.id == id
            && m.context_ceiling() >= 4096
            && m.workflow_server()
            && router.rank(m, ModelUse::SkillGeneration, choice) == Some(0)
    })
}

// Preserve the old local chat permission for the fixed-purpose selector. Only
// separately approved cloud entries can opt in. Model Router still checks
// authorization, local-only, billing, hard caps and the selected model.
#[allow(dead_code)]
fn limit_tool_routes(cfg: &mut ConfigV2) {
    let pool = &mut cfg.model_router;
    pool.free_mode = true;
    pool.classifier.clear();
    for model in &mut pool.models {
        let enabled = model.capability_enabled(meapet_config::router::Capability::Tools)
            && (model.allows_usage(ModelUse::ToolRouting)
                || if model.local_controls() {
                    model.allows_usage(ModelUse::SkillGeneration)
                } else {
                    model.is_local() && model.allows_usage(ModelUse::Chat)
                });
        model.uses.retain(|u| *u != ModelUse::ToolRouting);
        if enabled && matches!(model.protocol.as_str(), "ollama_chat" | "openai_chat") {
            model.uses.push(ModelUse::ToolRouting);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meapet_config::router::{Billing, Choice};

    #[cfg(windows)]
    #[test]
    fn local_generation_respects_disabled_purpose_even_with_chat_and_vision() {
        let mut cfg = ConfigV2::default();
        let choice = Choice::default();
        let id = cfg.model_router.models[1].id.clone();
        let m = &mut cfg.model_router.models[1];
        m.uses = vec![ModelUse::Chat, ModelUse::Vision];
        model_router::upgrade_local_presets(&mut cfg);
        assert!(handoff_model(&cfg, &choice, &id).is_some());
        cfg.model_router.models[1]
            .uses
            .retain(|u| *u != ModelUse::SkillGeneration);
        model_router::upgrade_local_presets(&mut cfg);
        assert!(handoff_model(&cfg, &choice, &id).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn acp_generation_needs_a_specific_local_model_and_no_vendor_privacy_block() {
        let mut cfg = ConfigV2::default();
        let mut choice = Choice::default();
        let id = cfg.model_router.models[0].id.clone();
        let accepts = |cfg: &ConfigV2, c: &Choice| handoff_model(cfg, c, &id).is_some();
        let m = &mut cfg.model_router.models[0];
        m.authorized = true;
        m.context_window = 4096;
        m.uses = vec![ModelUse::Chat];
        assert!(!accepts(&cfg, &choice));
        cfg.model_router.models[0].uses = vec![ModelUse::SkillGeneration];
        assert!(accepts(&cfg, &choice));
        choice.model = cfg.model_router.models[1].id.clone();
        assert!(
            accepts(&cfg, &choice),
            "text model locks do not govern the tools queue"
        );
        cfg.model_router.models[0]
            .disabled_capabilities
            .push(meapet_config::router::Capability::Tools);
        assert!(!accepts(&cfg, &choice));
        cfg.model_router.models[0].disabled_capabilities.clear();
        choice.model = id.clone();
        choice.local_only = true;
        assert!(!accepts(&cfg, &choice));
        choice.local_only = false;
        cfg.model_router.local_only = true;
        assert!(!accepts(&cfg, &choice));
        cfg.model_router.local_only = false;
        assert!(accepts(&cfg, &choice));
        for change in [
            (false, 4096, "http://127.0.0.1:11434", Billing::Local),
            (true, 4095, "http://127.0.0.1:11434", Billing::Local),
            (true, 4096, "http://127.0.0.1:11435", Billing::Local),
            (true, 4096, "http://127.0.0.1:11434", Billing::Free),
        ] {
            let m = &mut cfg.model_router.models[0];
            m.authorized = change.0;
            m.context_window = change.1;
            m.api_base = change.2.into();
            m.billing = change.3;
            assert!(!accepts(&cfg, &choice));
        }
    }

    #[test]
    fn remote_tool_selection_needs_its_own_grant_and_cannot_relax_cost_or_privacy() {
        let rank = |billing, uses: Vec<ModelUse>, authorized, private| {
            let mut cfg = ConfigV2::default();
            let r = &mut cfg.model_router;
            r.local_only = private;
            r.free_mode = false;
            r.classifier = "disabled".into();
            let m = &mut r.models[0];
            m.billing = billing;
            m.uses = uses;
            m.authorized = authorized;
            if billing != Billing::Local {
                m.api_base = "https://selector.example.invalid/v1".into();
                m.protocol = "openai_chat".into();
            }
            limit_tool_routes(&mut cfg);
            let r = &cfg.model_router;
            assert!(r.classifier.is_empty());
            assert!(r.free_mode);
            assert!(r.validate().is_ok());
            r.rank(&r.models[0], ModelUse::ToolRouting, &Choice::default())
        };
        use ModelUse::{Chat, ToolRouting as T};
        assert_eq!(rank(Billing::Local, vec![Chat], true, true), None);
        assert_eq!(
            rank(Billing::Local, vec![ModelUse::SkillGeneration], true, true),
            Some(0)
        );
        assert_eq!(rank(Billing::Free, vec![Chat], true, false), None);
        assert_eq!(rank(Billing::Free, vec![T], false, false), None);
        assert_eq!(rank(Billing::Free, vec![T], true, false), Some(1));
        assert_eq!(rank(Billing::Free, vec![T], true, true), None);
        assert_eq!(
            rank(Billing::FreeQuota, vec![Chat, T], true, false),
            Some(2)
        );
        assert_eq!(
            rank(Billing::Subscription, vec![Chat, T], true, false),
            Some(3)
        );
        assert_eq!(rank(Billing::FreeQuota, vec![Chat, T], true, true), None);
        assert_eq!(rank(Billing::Subscription, vec![Chat, T], true, true), None);
        for cost in [Billing::PayAsYouGo, Billing::Unknown] {
            assert_eq!(rank(cost, vec![Chat, T], true, false), None);
        }
    }
}

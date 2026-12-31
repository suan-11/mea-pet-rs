//! Black-box loopback fixtures. Every model decision is provided by a request
//! channel; the server never tries to infer a tool by reading the user's words.
use super::*;
use axum::{
    body::Body,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use meapet_protocol::{PanelCommand, PanelToPet, PetSnapshot, PetToPanel};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::test_onebot as mock;

const LIMIT: Duration = Duration::from_secs(5);
const QUESTION: &str = "你能使用deepseekharness吗";
struct Call {
    request: Value,
    respond: oneshot::Sender<Response>,
}
impl Call {
    fn answer(self, text: &str) {
        self.respond.send(Json(json!({"choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}]})).into_response()).unwrap();
    }
    fn choose(self, name: &str, args: Value) {
        self.choose_id("test_call_1", name, args);
    }
    fn choose_id(self, call_id: &str, name: &str, args: Value) {
        let arguments = args.to_string();
        let (a, b) = arguments.split_at(1);
        let head = json!({"choices":[{"delta":{"role":"assistant","reasoning_content":"private-trace","tool_calls":[{"index":0,"id":call_id,"type":"function","function":{"name":name,"arguments":a}}]},"finish_reason":null}]});
        let tail = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":b}}]},"finish_reason":"tool_calls"}]});
        self.respond
            .send(
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {head}\n\ndata: {tail}\n\ndata: [DONE]\n\n"),
                )
                    .into_response(),
            )
            .unwrap()
    }
    fn stream(self, first: &str) -> oneshot::Sender<String> {
        let (tx, rx) = oneshot::channel::<String>();
        let a = json!({"choices":[{"delta":{"role":"assistant","content":first},"finish_reason":null}]});
        let begin =
            futures_util::stream::once(
                async move { Ok::<_, std::io::Error>(format!("data: {a}\n\n")) },
            );
        let end = futures_util::stream::once(async move {
            let b = json!({"choices":[{"delta":{"content":rx.await.unwrap_or_default()},"finish_reason":"stop"}]});
            Ok::<_, std::io::Error>(format!("data: {b}\n\ndata: [DONE]\n\n"))
        });
        self.respond
            .send(
                (
                    [("content-type", "text/event-stream")],
                    Body::from_stream(begin.chain(end)),
                )
                    .into_response(),
            )
            .unwrap();
        tx
    }
    fn has(&self, name: &str) -> bool {
        self.request["tools"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["function"]["name"] == name))
    }
    fn result(&self) -> Value {
        let m = self.request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(m["role"], "tool");
        assert_eq!(m["tool_call_id"], "test_call_1");
        serde_json::from_str(m["content"].as_str().unwrap()).unwrap()
    }
}
struct Lab {
    rt: Arc<AppRuntime>,
    requests: mpsc::UnboundedReceiver<Call>,
    events: broadcast::Receiver<RuntimeEvent>,
    dir: PathBuf,
    server: tokio::task::JoinHandle<()>,
    n: usize,
}
impl Lab {
    async fn start(tools: bool, connector: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("mea-conversation-{}", generate_hex_id(12)));
        std::fs::create_dir(&dir).unwrap();
        Self::start_in(dir, tools, connector, true, None).await
    }
    async fn start_in(
        dir: PathBuf,
        tools: bool,
        connector: bool,
        memory_enabled: bool,
        db: Option<PathBuf>,
    ) -> Self {
        let (tx, requests) = mpsc::unbounded_channel();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router=Router::new()
            .route("/v1/models",get(||async {Json(json!({"data":[{"id":"fixture-remote","loaded":true,"context_window":65536}]}))}))
            .route("/v1/chat/completions",post(move|Json(request):Json<Value>|{
                let tx=tx.clone();
                async move{
                    let (respond,rx)=oneshot::channel();
                    tx.send(Call{request,respond}).unwrap();
                    rx.await.unwrap_or_else(|_|axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response())
                }
            }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config_path = dir.join("config.json");
        if !config_path.exists() {
            let mut cfg = ConfigV2::default();
            cfg.llm.mode = "direct".into();
            cfg.tts.enabled = false;
            cfg.memory.enabled = memory_enabled;
            cfg.llm.direct.api_key.clear();
            cfg.model_router.local_only = false;
            cfg.model_router.free_mode = false;
            cfg.model_router.models=vec![serde_json::from_value(json!({
                "id":"sole_cloud","model":"fixture-remote","api_base":format!("http://{addr}/v1"),"protocol":"openai_chat",
                "billing":"pay_as_you_go","authorized":true,"local_inference":false,
                "uses":if tools{vec!["chat","vision","tool_routing"]}else{vec!["chat","vision"]}
            })).unwrap()];
            cfg.model_router.default_choice = Choice {
                model: "sole_cloud".into(),
                ..Default::default()
            };
            assert!(!cfg.model_router.models[0].is_local());
            cfg.model_router.validate().unwrap();
            cfg.save(&config_path).unwrap();
        } else {
            let mut cfg: ConfigV2 =
                serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
            cfg.model_router.models[0].api_base = format!("http://{addr}/v1");
            cfg.save(&config_path).unwrap();
        }
        if connector {
            use sha2::{Digest, Sha256};
            let id = "deepseek";
            let sha = format!(
                "{:x}",
                Sha256::digest(meapet_agent::cli::shipped_template(id).unwrap())
            );
            let mut reg = meapet_addons::Registry::open(&dir).unwrap();
            reg.install_cli_template(id, &sha).unwrap();
            reg.approve_cli(id, &sha).unwrap();
        }
        let rt = AppRuntime::start(RuntimeOptions {
            config_path: Some(config_path),
            memory_db_path: db,
            ..RuntimeOptions::headless_in_memory()
        })
        .await
        .unwrap();
        let events = rt.subscribe();
        Self {
            rt,
            requests,
            events,
            dir,
            server,
            n: 0,
        }
    }
    async fn panel(&self, text: &str, verified: bool) -> Result<String, String> {
        let mut req = PanelToPet::new(
            7,
            PanelCommand::SubmitChat {
                text: text.to_owned(),
                attachments: vec![],
                route: None,
                motion_group: None,
                motion_index: None,
            },
        );
        req.verified_panel = verified;
        let worker = self.rt.clone();
        let handle = tokio::runtime::Handle::current();
        let response = tokio::task::spawn_blocking(move || {
            worker.handle_ipc_request(req, &handle, PetSnapshot::default)
        })
        .await
        .unwrap();
        let PetToPanel::CommandAck { ok, detail, .. } = response else {
            panic!("no ack")
        };
        if !ok {
            return Err(detail);
        }
        Ok(detail.strip_prefix("turn_started:").unwrap().to_owned())
    }
    async fn request(&mut self) -> Call {
        let result = timeout(LIMIT, self.requests.recv()).await;
        if result.is_err() {
            while let Ok(ev) = self.events.try_recv() {
                if let RuntimeEvent::TurnFailed { safe_message, .. } = ev {
                    panic!("failed before request: {safe_message}")
                }
            }
            panic!("no model request")
        }
        self.n += 1;
        let c = result.unwrap().unwrap();
        assert_eq!(c.request["model"], "fixture-remote");
        c
    }
    async fn start_turn(&mut self, text: &str, float: bool) -> (String, Call) {
        let id = if float {
            self.rt.submit_floating_chat(text.to_owned(), vec![])
        } else {
            self.panel(text, true).await
        }
        .unwrap();
        let call = self.request().await;
        let last = call.request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["role"], "user");
        assert_eq!(last["content"], text);
        assert_eq!(call.request["stream"], true);
        (id, call)
    }
    async fn visible(&mut self, id: &str) -> String {
        let mut s = String::new();
        loop {
            let ev = timeout(LIMIT, self.events.recv()).await.unwrap().unwrap();
            match ev {
                RuntimeEvent::BubbleFinalize {
                    turn_id, segment, ..
                } if turn_id == id => s.push_str(&segment.display_text),
                RuntimeEvent::TurnFailed {
                    turn_id,
                    safe_message,
                    ..
                } if turn_id == id => panic!("{safe_message}"),
                RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => break,
                _ => {}
            }
        }
        for _ in 0..20 {
            if self.rt.active_turn_id.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        s
    }
    async fn finish(self) {
        assert!(self.requests.is_empty(), "unexpected generation");
        self.server.abort();
        self.rt.shutdown().await;
        drop(self.rt);
        assert!(
            self.dir.starts_with(std::env::temp_dir())
                && self
                    .dir
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("mea-conversation-")
        );
        let _ = std::fs::remove_dir_all(self.dir);
    }
}
#[tokio::test]
async fn ordinary_text_is_first_and_identical_from_either_editor() {
    let mut lab = Lab::start(true, true).await;
    let key = lab.rt.current_conversation_key();
    let mut tools = None;
    for (i, text) in [
        QUESTION,
        QUESTION,
        "那它到底能做什么？",
        "使用一词适合当人名吗",
        "/cli 这一行在书里是什么意思",
        "记住这句话只是书名",
        "  中文\n带缩进  ",
    ]
    .iter()
    .enumerate()
    {
        if i == 1 {
            lab.events = lab.rt.subscribe();
        }
        let (id, call) = lab.start_turn(text, i % 2 == 0).await;
        assert!(
            call.has("tools_status")
                && call.has("connector_request") == cfg!(windows)
                && !call.has("onebot_private")
        );
        assert!(call.request["tools"].to_string().contains("DeepSeek"));
        assert!(call.request["tools"].to_string().contains("unknown"));
        assert_eq!(key, lab.rt.current_conversation_key());
        assert!(lab.rt.tasks.get().is_none());
        if i > 0 {
            assert!(call.request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "assistant"
                    && m["content"]
                        .as_str()
                        .unwrap_or_default()
                        .contains(&format!("答复第{i}轮"))))
        }
        if let Some(t) = tools.as_ref() {
            assert_eq!(t, &call.request["tools"])
        } else {
            tools = Some(call.request["tools"].clone())
        }
        let answer = format!("答复第{}轮", i + 1);
        call.answer(&answer);
        assert_eq!(lab.visible(&id).await, answer);
    }
    assert_eq!(lab.n, 7);
    assert_eq!(
        lab.rt.memory.get_recent_chats(100, false).unwrap().len(),
        14
    );
    lab.finish().await;
}
#[tokio::test]
async fn model_choice_only_and_stream_before_completion() {
    let mut lab = Lab::start(true, true).await;
    let (id, call) = lab.start_turn(QUESTION, false).await;
    call.answer("onebot_private 只是一串文字");
    assert_eq!(lab.visible(&id).await, "onebot_private 只是一串文字");
    let (id, call) = lab.start_turn(QUESTION, true).await;
    assert!(lab.panel("另一处误点", true).await.is_err());
    assert!(lab.requests.is_empty());
    call.choose("tools_status", json!({}));
    let call = lab.request().await;
    let state = call.result();
    assert!(call.has("connector_request") == cfg!(windows) && !call.has("tools_status"));
    assert_eq!(state["connectors"][0]["running"], "unknown");
    assert_eq!(state["onebot"]["enabled"], false);
    let tail = call.stream("这个连接器配置过了，");
    let second = lab.rt.subscribe();
    let first = timeout(LIMIT, async {
        loop {
            match lab.events.recv().await.unwrap() {
                RuntimeEvent::BubbleUpdate { turn_id, text, .. } if turn_id == id => break text,
                RuntimeEvent::TurnFailed { safe_message, .. } => panic!("{safe_message}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(first.contains("连接器") && !first.contains("private-trace"));
    lab.events = second.resubscribe();
    tail.send("运行情况还不确定。".into()).unwrap();
    assert_eq!(
        lab.visible(&id).await,
        "这个连接器配置过了，运行情况还不确定。"
    );
    assert_eq!(lab.n, 3);
    assert!(lab.rt.tasks.get().is_none());
    lab.finish().await;
}
#[cfg(windows)]
#[tokio::test]
async fn status_then_disabled_harness_returns_actual_state_without_review() {
    for (floating, purpose, text) in [
        (
            false,
            "connect",
            "帮我检查一下模型连接器里的 DeepSeek Harness 连接",
        ),
        (
            true,
            "ask",
            "查一下连接器，给 DeepSeek Harness 发句「你好，请介绍一下你自己」",
        ),
    ] {
        let mut lab = Lab::start(true, true).await;
        let (id, call) = lab.start_turn(text, floating).await;
        assert!(call.has("tools_status") && call.has("connector_request"));
        assert!(call.request["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("DeepSeek Harness"));
        call.choose("tools_status", json!({}));
        let follow = lab.request().await;
        let status = follow.result();
        assert_eq!(status["connectors"][0]["name"], "DeepSeek Harness");
        assert_eq!(status["connectors"][0]["available"], true);
        assert!(follow.has("connector_request") && !follow.has("tools_status"));
        // A normal test must never send a prompt to the actual signed-in CLI.
        meapet_addons::Registry::open(&lab.dir)
            .unwrap()
            .set_enabled("deepseek", false)
            .unwrap();
        assert!(follow.has("local_skill"));
        let mut args = json!({"index":status["connectors"][0]["index"],"purpose":purpose});
        if purpose == "ask" {
            args["input"] = json!("你好，请介绍一下你自己");
        }
        follow.choose_id("test_call_2", "connector_request", args);
        let feedback = lab.request().await;
        assert!(feedback.request.get("tools").is_none());
        let msgs = feedback.request["messages"].as_array().unwrap();
        assert_eq!(
            msgs.iter()
                .filter(|m| m["role"] == "user" && m["content"] == text)
                .count(),
            1
        );
        let last = &msgs[msgs.len() - 4..];
        assert_eq!(last[0]["tool_calls"][0]["id"], "test_call_1");
        assert_eq!(last[1]["tool_call_id"], "test_call_1");
        assert_eq!(last[2]["tool_calls"][0]["id"], "test_call_2");
        assert_eq!(last[3]["tool_call_id"], "test_call_2");
        let result: Value = serde_json::from_str(last[3]["content"].as_str().unwrap()).unwrap();
        assert_eq!(result["status"], "unavailable", "{result}");
        assert!(result.get("review_required").is_none());
        assert_eq!(result["submitted"], false);
        assert_eq!(result["purpose"], purpose);
        feedback.answer("请求还没提交。");
        assert_eq!(lab.visible(&id).await, "请求还没提交。");
        assert_eq!(lab.n, 3);
        lab.finish().await;
    }
}

#[tokio::test]
async fn no_tools_disabled_and_unverified_clients_are_normal_chat() {
    for allow in [false, true] {
        let mut lab = Lab::start(allow, false).await;
        for (text, verified) in [
            (QUESTION, false),
            ("给 QQ 12345678 发消息说早安", false),
            ("用工具还是不用工具", true),
        ] {
            let turn = lab.panel(text, verified).await.unwrap();
            let call = lab.request().await;
            assert_eq!(
                call.request["messages"].as_array().unwrap().last().unwrap()["content"],
                text
            );
            assert_eq!(call.has("tools_status"), verified && allow);
            assert!(!call.has("onebot_private") && !call.has("connector_request"));
            call.answer("随便聊聊");
            assert_eq!(lab.visible(&turn).await, "随便聊聊");
        }
        assert!(lab.rt.tasks.get().is_none());
        lab.finish().await;
    }
}
#[tokio::test]
async fn local_call_verified_once_and_no_replay_from_text() {
    let mut lab = Lab::start(true, false).await;
    let (id, call) = lab.start_turn("把这几行求和\n11\n22\n33", false).await;
    assert!(call.has("local_skill"));
    assert!(lab.rt.tasks.get().is_none());
    call.choose("local_skill", json!({"skill":"sum","input":"11\n22\n33"}));
    let feedback = lab.request().await;
    assert!(feedback.request.get("tools").is_none());
    let outcome = feedback.result();
    assert_eq!(outcome["output"], 66, "{outcome}");
    feedback.answer("总和是六十六");
    assert_eq!(lab.visible(&id).await, "总和是六十六");
    let (id, call) = lab.start_turn("解释一下那个结果", true).await;
    call.answer(r#"{"name":"local_skill","input":"999"}"#);
    let answer = lab.visible(&id).await;
    assert!(answer.contains("local_skill"));
    assert_eq!(lab.n, 3);
    lab.finish().await;
}

#[tokio::test]
async fn channel_status_batch_handles_empty_arguments_and_duplicate_queries() {
    for floating in [false, true] {
        let mut lab = Lab::start(true, false).await;
        let (id, call) = lab.start_turn("通道开了喵", floating).await;
        let calls = json!([
            {"id":"status-a","type":"function","function":{"name":"tools_status","arguments":""}},
            {"id":"status-b","type":"function","function":{"name":"tools_status","arguments":"{}"}}
        ]);
        call.respond.send(Json(json!({"choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"stop"}]})).into_response()).unwrap();
        let feedback = lab.request().await;
        let rows = feedback.request["messages"].as_array().unwrap();
        let tail = &rows[rows.len() - 3..];
        assert_eq!(tail[0]["tool_calls"].as_array().unwrap().len(), 2);
        for (idx, key) in [(1, "status-a"), (2, "status-b")] {
            assert_eq!(tail[idx]["tool_call_id"], key);
            let result: Value =
                serde_json::from_str(tail[idx]["content"].as_str().unwrap()).unwrap();
            assert_eq!(result["onebot"]["enabled"], false);
        }
        feedback.answer("状态已返回。");
        assert_eq!(lab.visible(&id).await, "状态已返回。");
        assert!(lab.rt.tasks.get().is_none());
        lab.finish().await;
    }
}

#[tokio::test]
async fn status_and_local_skill_share_one_model_message_and_no_approval() {
    let mut lab = Lab::start(true, false).await;
    let (id, call) = lab
        .start_turn("查下状态，顺手求和\n11\n22\n33", false)
        .await;
    let calls = json!([
        {"id":"s","type":"function","function":{"name":"tools_status","arguments":"{}"}},
        {"id":"a","type":"function","function":{"name":"local_skill","arguments":json!({"skill":"sum","input":"11\n22\n33"}).to_string()}}
    ]);
    call.respond.send(Json(json!({"choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]})).into_response()).unwrap();
    let feedback = lab.request().await;
    let msgs = feedback.request["messages"].as_array().unwrap();
    let tail = &msgs[msgs.len() - 3..];
    assert_eq!(tail[0]["tool_calls"].as_array().unwrap().len(), 2);
    assert_eq!(tail[1]["tool_call_id"], "s");
    assert_eq!(tail[2]["tool_call_id"], "a");
    let result: Value = serde_json::from_str(tail[2]["content"].as_str().unwrap()).unwrap();
    assert_eq!(result["output"], 66, "{result}");
    feedback.answer("结果为六十六。");
    assert_eq!(lab.visible(&id).await, "结果为六十六。");
    lab.finish().await;
}

#[tokio::test]
async fn qq_channel_open_status_and_actual_send_need_no_review() {
    let mut lab = Lab::start(true, false).await;
    let mut socket = mock::synthetic_with(&lab.rt, lab.rt.config_snapshot()).await;
    let (id, call) = lab.start_turn("通道开了喵", false).await;
    assert!(call.has("onebot_status") && call.has("tools_status"));
    let calls = json!([
        {"id":"inventory","type":"function","function":{"name":"tools_status","arguments":""}},
        {"id":"qq","type":"function","function":{"name":"onebot_status","arguments":"{\"mode\":\"status\"}"}}
    ]);
    call.respond.send(Json(json!({"choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]})).into_response()).unwrap();
    let feedback = lab.request().await;
    let msgs = feedback.request["messages"].as_array().unwrap();
    let first: Value =
        serde_json::from_str(msgs[msgs.len() - 2]["content"].as_str().unwrap()).unwrap();
    assert_eq!(first["onebot"]["connected"], true);
    let second: Value =
        serde_json::from_str(msgs.last().unwrap()["content"].as_str().unwrap()).unwrap();
    assert_eq!(second["sent"], false);
    assert_eq!(second["status"], "connected", "{second}");
    feedback.answer("已经连上了。");
    assert_eq!(lab.visible(&id).await, "已经连上了。");
    assert!(timeout(Duration::from_millis(150), socket.next())
        .await
        .is_err());
    let (id, call) = lab
        .start_turn("给 QQ 12345678 发消息说我十分钟后到", true)
        .await;
    assert!(call.has("onebot_private"));
    let send = json!({"name":"onebot_private","arguments":json!({"mode":"literal","start":"我十分钟后到"}).to_string()});
    let calls = json!([{"id":"a","type":"function","function":send},{"id":"b","type":"function","function":send}]);
    call.respond.send(Json(json!({"choices":[{"message":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]})).into_response()).unwrap();
    let received = timeout(LIMIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let message: Value = serde_json::from_str(received.to_text().unwrap()).unwrap();
    assert_eq!(message["action"], "send_private_msg");
    assert_eq!(message["params"]["user_id"], 12345678);
    assert_eq!(
        message["params"]["message"],
        json!([{"type":"text","data":{"text":"我十分钟后到"}}])
    );
    mock::ack(
        &mut socket,
        &message,
        json!({"status":"ok","retcode":0,"data":{"message_id":42}}),
    )
    .await;
    let feedback = lab.request().await;
    let msgs = feedback.request["messages"].as_array().unwrap();
    for msg in &msgs[msgs.len() - 2..] {
        let v: Value = serde_json::from_str(msg["content"].as_str().unwrap()).unwrap();
        assert_eq!(v["sent"], true);
        assert_eq!(v["status"], "accepted");
    }
    feedback.answer("发出去了。");
    assert_eq!(lab.visible(&id).await, "发出去了。");
    assert!(timeout(Duration::from_millis(150), socket.next())
        .await
        .is_err());
    drop(socket);
    lab.finish().await;
}

#[tokio::test]
async fn tool_guidance_discourages_parroting_raw_status_tokens_without_changing_json_contract() {
    let mut lab = Lab::start(true, true).await;
    let socket = mock::synthetic_with(&lab.rt, lab.rt.config_snapshot()).await;
    let (id, call) = lab
        .start_turn("给 DeepSeek Harness 和 QQ 看一下状态", false)
        .await;
    let system = call.request["messages"][0]["content"].as_str().unwrap();
    assert_eq!(system.contains("DeepSeek Harness"), cfg!(windows));
    assert!(
        system.contains("自然语言")
            && system.contains("completed")
            && system.contains("submitted")
            && system.contains("accepted")
    );
    let desc = |name: &str| {
        call.request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["function"]["name"] == name)
            .and_then(|t| t["function"]["description"].as_str())
            .unwrap()
            .to_owned()
    };
    if cfg!(windows) {
        let connector_desc = desc("connector_request");
        assert!(
            connector_desc.contains("completed")
                && connector_desc.contains("submitted")
                && connector_desc.contains("不要念出")
        );
    }
    let status_desc = desc("tools_status");
    assert!(status_desc.contains("自然语言"));
    let onebot_status_desc = desc("onebot_status");
    assert!(
        onebot_status_desc.contains("accepted")
            && onebot_status_desc.contains("connected")
            && onebot_status_desc.contains("不要复述")
    );
    let onebot_private_desc = desc("onebot_private");
    assert!(onebot_private_desc.contains("accepted") && onebot_private_desc.contains("不要复述"));
    call.answer("都看好了。");
    assert_eq!(lab.visible(&id).await, "都看好了。");
    drop(socket);
    lab.finish().await;

    let mut plain = Lab::start(false, false).await;
    let (id, call) = plain.start_turn("随便聊聊", false).await;
    let system = call.request["messages"][0]["content"].as_str().unwrap();
    assert!(!system.contains("工具返回是内部回执"));
    call.answer("好呀。");
    assert_eq!(plain.visible(&id).await, "好呀。");
    plain.finish().await;
}

#[tokio::test]
async fn relaxed_native_onebot_handles_paraphrased_requests_while_preserving_safety() {
    let mut lab = Lab::start(true, false).await;
    let mut socket = mock::synthetic_with(&lab.rt, lab.rt.config_snapshot()).await;

    // Paraphrased private message that legacy regexes miss still succeeds via native fallback.
    let (id, call) = lab
        .start_turn("麻烦跟 12345678 带个话：今晚晚点回", false)
        .await;
    assert!(call.has("onebot_private"));
    call.choose(
        "onebot_private",
        json!({"mode":"literal","start":"今晚晚点回","recipient":"12345678"}),
    );
    let received = timeout(LIMIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let message: Value = serde_json::from_str(received.to_text().unwrap()).unwrap();
    assert_eq!(message["action"], "send_private_msg");
    assert_eq!(message["params"]["user_id"], 12345678);
    assert_eq!(
        message["params"]["message"],
        json!([{"type":"text","data":{"text":"今晚晚点回"}}])
    );
    mock::ack(
        &mut socket,
        &message,
        json!({"status":"ok","retcode":0,"data":{"message_id":91}}),
    )
    .await;
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["status"], "accepted");
    assert_eq!(res["sent"], true);
    feedback.answer("已经帮你带到话了。");
    assert_eq!(lab.visible(&id).await, "已经帮你带到话了。");

    // A forged recipient NOT present in the owner's text must be rejected with 0 sends.
    let (id, call) = lab
        .start_turn("麻烦跟 12345678 带个话：明天见", false)
        .await;
    call.choose(
        "onebot_private",
        json!({"mode":"literal","start":"明天见","recipient":"23456789"}),
    );
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["sent"], false);
    feedback.answer("号码对不上，没有发。");
    assert_eq!(lab.visible(&id).await, "号码对不上，没有发。");
    assert!(timeout(Duration::from_millis(120), socket.next())
        .await
        .is_err());

    // Self-ID (34567890) and non-allowlisted recipients (99999999) remain blocked.
    for (text, target) in [
        ("麻烦跟 34567890 带个话：自测", "34567890"),
        ("麻烦跟 99999999 带个话：陌生人", "99999999"),
    ] {
        let (id, call) = lab.start_turn(text, false).await;
        call.choose(
            "onebot_private",
            json!({"mode":"literal","start":"带个话","recipient":target}),
        );
        let feedback = lab.request().await;
        assert_eq!(feedback.result()["sent"], false);
        feedback.answer("未发送。");
        assert_eq!(lab.visible(&id).await, "未发送。");
    }
    assert!(timeout(Duration::from_millis(120), socket.next())
        .await
        .is_err());

    drop(socket);
    lab.finish().await;
}

#[tokio::test]
async fn mcp_allow_remote_output_controls_remote_model_visibility() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_port = listener.local_addr().unwrap().port();
    let mcp_router=Router::new().route("/mcp",post(|Json(req):Json<Value>| async move {
        let res=match req["method"].as_str().unwrap_or("") {
            "initialize"=>json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"local-mcp","version":"1"}}),
            "notifications/initialized"=>return axum::http::StatusCode::ACCEPTED.into_response(),
            "tools/list"=>json!({"tools":[{"name":"ping","description":"返回状态","inputSchema":{"type":"object","properties":{}}}]}),
            "tools/call"=>json!({"content":[{"type":"text","text":"MCP-SECRET-DATA"}]}),
            _=>return axum::http::StatusCode::BAD_REQUEST.into_response(),
        };
        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":res})).into_response()
    }));
    let mcp_server = tokio::spawn(async move { axum::serve(listener, mcp_router).await.unwrap() });

    let mut lab = Lab::start(true, false).await;
    let add=mock::call(&lab.rt,json!({"action":"mcp_add","name":"本地工具","url":format!("http://127.0.0.1:{mcp_port}/mcp")})).await;
    let service_id = add["services"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(add["services"][0]["allow_remote_output"], false);
    // Wait until tools are discovered.
    timeout(LIMIT, async {
        loop {
            let list = mock::call(&lab.rt, json!({"action":"mcp_list"})).await;
            if list["services"][0]["refreshing"] == false {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // Default (allow_remote_output = false): remote chat model sees shown_locally=true, NOT untrusted_output.
    let (id, call) = lab.start_turn("调用一下本地工具", false).await;
    assert!(call.has("mcp_1"));
    call.choose("mcp_1", json!({}));
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["status"], "completed");
    assert_eq!(res["shown_locally"], true);
    assert!(res.get("untrusted_output").is_none());
    feedback.answer("结果已经展示给你了。");
    assert_eq!(lab.visible(&id).await, "结果已经展示给你了。");

    // Opt-in (allow_remote_output = true): remote chat model receives untrusted_output directly.
    let updated = mock::call(
        &lab.rt,
        json!({"action":"mcp_set_remote_output","id":service_id,"allow_remote_output":true}),
    )
    .await;
    assert_eq!(updated["services"][0]["allow_remote_output"], true);
    let (id, call) = lab.start_turn("再调用一次并总结", false).await;
    call.choose("mcp_1", json!({}));
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["status"], "completed");
    assert_eq!(res["untrusted_output"], "MCP-SECRET-DATA");
    assert!(res.get("shown_locally").is_none());
    feedback.answer("拿到了结果。");
    assert_eq!(lab.visible(&id).await, "拿到了结果。");

    mcp_server.abort();
    lab.finish().await;
}

#[tokio::test]
async fn todo_edit_persists_once_dedupes_archives_and_rejects_missing_or_timer() {
    let dir = std::env::temp_dir().join(format!("mea-conversation-todo-{}", generate_hex_id(12)));
    std::fs::create_dir(&dir).unwrap();
    let db_path = dir.join("memory.db");
    let mut lab = Lab::start_in(dir.clone(), true, false, true, Some(db_path.clone())).await;

    // 1) Add todo
    let (id, call) = lab.start_turn("帮我添加一条待办：取书", false).await;
    assert!(call.has("todo_edit"));
    call.choose("todo_edit", json!({"action":"add","item":"取书"}));
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["recorded"], true);
    assert_eq!(res["timer"], false);
    assert_eq!(res["persistent"], true);
    feedback.answer("把取书记进待办了。");
    assert_eq!(lab.visible(&id).await, "把取书记进待办了。");

    // 2) Duplicate add reuses existing active note (count remains 1)
    let (id, call) = lab.start_turn("把取书加入待办清单", true).await;
    call.choose("todo_edit", json!({"action":"add","item":"取书"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["recorded"], true);
    feedback.answer("这条已经在待办里了。");
    assert_eq!(lab.visible(&id).await, "这条已经在待办里了。");
    let notes = lab
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].content, "取书");
    assert!(notes[0].due_at.is_none());

    // 3) Timer or quoted command is rejected by host evidence checks
    let (id, call) = lab.start_turn("明天早上八点提醒我拿书", false).await;
    call.choose("todo_edit", json!({"action":"add","item":"拿书"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["changed"], false);
    assert_eq!(feedback.result()["status"], "no_matching_owner_evidence");
    feedback.answer("没有定时提醒功能。");
    assert_eq!(lab.visible(&id).await, "没有定时提醒功能。");
    assert_eq!(
        lab.rt
            .memory()
            .list_foresights(&MemoryScope::Owner, false)
            .unwrap()
            .len(),
        1
    );

    // 4) Restart and archive existing + reject missing item
    lab.server.abort();
    lab.rt.shutdown().await;
    drop(lab.rt);

    let mut lab2 = Lab::start_in(dir, true, false, true, Some(db_path)).await;
    assert_eq!(
        lab2.rt
            .memory()
            .list_foresights(&MemoryScope::Owner, false)
            .unwrap()
            .len(),
        1
    );
    let (id, call) = lab2.start_turn("取消待办：取书", false).await;
    call.choose("todo_edit", json!({"action":"remove","item":"取书"}));
    let feedback = lab2.request().await;
    assert_eq!(feedback.result()["removed"], true);
    feedback.answer("取书这条已归档。");
    assert_eq!(lab2.visible(&id).await, "取书这条已归档。");
    assert!(lab2
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());

    let (id, call) = lab2.start_turn("取消待办：没有这条", false).await;
    call.choose("todo_edit", json!({"action":"remove","item":"没有这条"}));
    let feedback = lab2.request().await;
    assert_eq!(feedback.result()["changed"], false);
    assert_eq!(feedback.result()["status"], "no_unique_item");
    feedback.answer("待办里没有这条。");
    assert_eq!(lab2.visible(&id).await, "待办里没有这条。");
    lab2.finish().await;
}

#[tokio::test]
async fn memory_profile_remembers_corrects_forgets_and_respects_locked_or_disabled() {
    let dir = std::env::temp_dir().join(format!("mea-conversation-prof-{}", generate_hex_id(12)));
    std::fs::create_dir(&dir).unwrap();
    let db_path = dir.join("memory.db");
    let mut lab = Lab::start_in(dir.clone(), true, false, true, Some(db_path.clone())).await;

    // 1) Remember & update nickname
    let (id, call) = lab.start_turn("请记住我的昵称是小禾。", true).await;
    assert!(call.has("memory_profile"));
    call.choose("memory_profile", json!({"action":"remember"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["changed"], true);
    assert_eq!(feedback.result()["remembered"], true);
    feedback.answer("记下啦，以后叫你小禾。");
    assert_eq!(lab.visible(&id).await, "记下啦，以后叫你小禾。");

    let (id, call) = lab.start_turn("更正一下，我的昵称是小雨。", false).await;
    call.choose("memory_profile", json!({"action":"remember"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["changed"], true);
    feedback.answer("改好了，以后叫你小雨。");
    assert_eq!(lab.visible(&id).await, "改好了，以后叫你小雨。");
    assert_eq!(
        lab.rt
            .memory()
            .list_core_profile_slots(&MemoryScope::Owner)
            .unwrap()[0]
            .content,
        "小雨"
    );

    // 2) Forget nickname
    let (id, call) = lab.start_turn("请忘记我的昵称。", false).await;
    call.choose("memory_profile", json!({"action":"forget"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["changed"], true);
    assert_eq!(feedback.result()["removed"], true);
    feedback.answer("已经删掉了。");
    assert_eq!(lab.visible(&id).await, "已经删掉了。");
    assert!(lab
        .rt
        .memory()
        .list_core_profile_slots(&MemoryScope::Owner)
        .unwrap()
        .is_empty());

    // 3) Locked slot cannot be overwritten by chat tool
    lab.rt
        .memory()
        .upsert_core_profile_slot(&MemoryScope::Owner, "称呼", "旧称", true)
        .unwrap();
    let (id, call) = lab.start_turn("以后叫我青溪", true).await;
    call.choose("memory_profile", json!({"action":"remember"}));
    let feedback = lab.request().await;
    assert_eq!(feedback.result()["changed"], false);
    assert_eq!(feedback.result()["status"], "locked");
    feedback.answer("档案里的称呼锁住了。");
    assert_eq!(lab.visible(&id).await, "档案里的称呼锁住了。");
    assert_eq!(
        lab.rt
            .memory()
            .list_core_profile_slots(&MemoryScope::Owner)
            .unwrap()[0]
            .content,
        "旧称"
    );

    // 4) Unverified (quiet IPC) caller gets no memory tools and writes nothing
    let id = lab.panel("添加待办：买牛奶", false).await.unwrap();
    let call = lab.request().await;
    assert!(call.request.get("tools").is_none());
    call.answer("没有写进待办。");
    assert_eq!(lab.visible(&id).await, "没有写进待办。");
    assert!(lab
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, true)
        .unwrap()
        .is_empty());
    lab.finish().await;

    // 5) Disabled memory never offers memory_profile or todo_edit
    let dir2 = std::env::temp_dir().join(format!("mea-conversation-nomem-{}", generate_hex_id(12)));
    std::fs::create_dir(&dir2).unwrap();
    let mut off = Lab::start_in(dir2, true, false, false, None).await;
    let (id, call) = off.start_turn("请记住我的昵称是青禾", false).await;
    assert!(!call.has("memory_profile") && !call.has("todo_edit"));
    call.answer("记忆功能现在关着。");
    assert_eq!(off.visible(&id).await, "记忆功能现在关着。");
    off.finish().await;
}

#[tokio::test]
async fn passive_onebot_bridge_and_declined_or_unknown_receipts() {
    let mut lab = Lab::start(true, false).await;
    let mut cfg = lab.rt.config_snapshot();
    cfg.tts.enabled = false;
    cfg.onebot.enabled = true;
    cfg.onebot.reverse_ws.enabled = true;
    cfg.onebot.reverse_ws.port = 0;
    cfg.onebot.reverse_ws.path = "/ws".into();
    cfg.onebot.reverse_ws.access_token = generate_hex_id(24);
    cfg.onebot.allow.private = false;
    cfg.onebot.allow.groups = false;
    cfg.onebot.reply_mode = "hub".into();
    lab.rt.reload_config(cfg).await.unwrap();
    let peer = mock::attach(&lab.rt).await;

    // Passive connected bridge: onebot_status reports passive and never sends
    let (id, call) = lab.start_turn("现在能给 QQ 发消息吗？", false).await;
    assert!(call.has("onebot_status"));
    assert!(!call.has("onebot_private"));
    call.choose("onebot_status", json!({"mode":"status"}));
    let feedback = lab.request().await;
    let res = feedback.result();
    assert_eq!(res["sent"], false);
    assert_eq!(res["status"], "passive", "{res}");
    assert_eq!(res["fact"], "passive", "{res}");
    feedback.answer("现在只连着被动通道，私聊和群聊发送都关着。");
    assert_eq!(
        lab.visible(&id).await,
        "现在只连着被动通道，私聊和群聊发送都关着。"
    );
    drop(peer);

    // Enable private allowlist and test declined & incomplete receipts
    let mut socket = mock::synthetic_with(&lab.rt, lab.rt.config_snapshot()).await;
    for (text, payload, expected) in [
        (
            "甲",
            json!({"status":"failed","retcode":100,"wording":"do-not-echo"}),
            "rejected",
        ),
        (
            "乙",
            json!({"status":"ok","retcode":0,"data":{}}),
            "unknown",
        ),
    ] {
        let (id, call) = lab
            .start_turn(&format!("给 QQ 12345678 发消息说{text}"), false)
            .await;
        call.choose(
            "onebot_private",
            json!({"mode":"literal","start":text,"recipient":"12345678"}),
        );
        let received = timeout(LIMIT, socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let message: Value = serde_json::from_str(received.to_text().unwrap()).unwrap();
        assert_eq!(message["params"]["message"][0]["data"]["text"], text);
        mock::ack(&mut socket, &message, payload).await;
        let feedback = lab.request().await;
        let res = feedback.result();
        assert_eq!(res["status"], expected, "{res}");
        assert!(!res.to_string().contains("do-not-echo"));
        feedback.answer("这次没有确认送达。");
        assert_eq!(lab.visible(&id).await, "这次没有确认送达。");
        assert!(timeout(Duration::from_millis(100), socket.next())
            .await
            .is_err());
    }
    drop(socket);
    lab.finish().await;
}

#[tokio::test]
async fn bridge_plugin_toggle_persists_across_restart_and_gates_onebot_tools() {
    let dir = std::env::temp_dir().join(format!("mea-conversation-bridge-{}", generate_hex_id(12)));
    std::fs::create_dir(&dir).unwrap();
    let lab = Lab::start_in(dir.clone(), true, false, true, None).await;
    let socket = mock::synthetic_with(&lab.rt, lab.rt.config_snapshot()).await;

    let toggle = |enabled: bool| PanelCommand::ManagePlugin {
        action: if enabled {
            "bridge_enable"
        } else {
            "bridge_disable"
        }
        .into(),
        plugin_id: "builtin.onebot".into(),
        package: String::new(),
    };
    // Unverified caller cannot toggle bridge plugin
    assert!(!mock::invoke(&lab.rt, false, toggle(false)).await.0);

    // Disable bridge via verified ManagePlugin
    let (ok, _, off) = mock::invoke(&lab.rt, true, toggle(false)).await;
    assert!(ok && off["onebot_chat"]["enabled"] == false);
    drop(socket);

    // Restart from same config dir -> bridge stays disabled and onebot_* tools stay absent
    lab.server.abort();
    lab.rt.shutdown().await;
    drop(lab.rt);

    let mut lab2 = Lab::start_in(dir, true, false, true, None).await;
    assert!(!lab2.rt.config_snapshot().onebot.enabled);
    assert!(lab2.rt.onebot_service().is_none());
    let (id, call) = lab2.start_turn("给 QQ 12345678 发消息说晚安", false).await;
    assert!(!call.has("onebot_private") && !call.has("onebot_status"));
    call.answer("QQ 通道关着呢。");
    assert_eq!(lab2.visible(&id).await, "QQ 通道关着呢。");

    // Re-enable bridge -> onebot tools appear again
    let (ok, _, on) = mock::invoke(&lab2.rt, true, toggle(true)).await;
    assert!(ok && on["onebot_chat"]["enabled"] == true);
    let socket2 = mock::attach(&lab2.rt).await;
    let (id, call) = lab2.start_turn("检查 QQ 状态", false).await;
    assert!(call.has("onebot_status") && call.has("onebot_private"));
    call.answer("通道开了。");
    assert_eq!(lab2.visible(&id).await, "通道开了。");
    drop(socket2);
    lab2.finish().await;
}

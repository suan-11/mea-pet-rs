//! Only live_strata uses a real text model. It still has no real account,
//! credentials, user profile, desktop, audio, MCP or external task service.
use super::*;
use crate::test_onebot as mock;
use axum::{
    body::Body,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::StreamExt;
use meapet_config::router::Billing;
use meapet_protocol::{PanelCommand, PanelToPet, PetSnapshot, PetToPanel};
use mock::{ack, call, invoke, synthetic_with, Peer};
use tokio::sync::oneshot;
use tokio::time::timeout;

const TRIAL: &str = "你试试看能不能给咱的 QQ 发消息";
const SELF: &str = "12345678";
const ACCEPTED: &str = "accepted";
const CHAT_LIMIT: Duration = Duration::from_secs(6);

struct MockCall {
    request: Value,
    respond: oneshot::Sender<Response>,
}

impl MockCall {
    fn answer(self, text: &str) {
        self.respond
            .send(
                Json(json!({
                    "choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]
                }))
                .into_response(),
            )
            .unwrap();
    }

    fn choose(self, name: &str, args: Value) {
        self.choose_id("proof_call_1", name, args);
    }

    fn choose_id(self, call_id: &str, name: &str, args: Value) {
        let arguments = args.to_string();
        let split = arguments.len().min(1);
        let (a, b) = arguments.split_at(split);
        let head = json!({
            "choices": [{
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": name, "arguments": a}}]
                },
                "finish_reason": null
            }]
        });
        let tail = json!({
            "choices": [{
                "delta": {"tool_calls": [{"index": 0, "function": {"arguments": b}}]},
                "finish_reason": "tool_calls"
            }]
        });
        self.respond
            .send(
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {head}\n\ndata: {tail}\n\ndata: [DONE]\n\n"),
                )
                    .into_response(),
            )
            .unwrap();
    }

    fn stall_stream(self) -> oneshot::Sender<String> {
        let (tx, rx) = oneshot::channel::<String>();
        let head = json!({
            "choices": [{
                "delta": {"role": "assistant", "reasoning_content": "thinking"},
                "finish_reason": null
            }]
        });
        let begin = futures_util::stream::once(async move {
            Ok::<_, std::io::Error>(format!("data: {head}\n\n"))
        });
        let end = futures_util::stream::once(async move {
            let tail = rx.await.unwrap_or_default();
            let body = json!({
                "choices": [{"delta": {"content": tail}, "finish_reason": "stop"}]
            });
            Ok::<_, std::io::Error>(format!("data: {body}\n\ndata: [DONE]\n\n"))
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

    fn hold(self) -> oneshot::Sender<Response> {
        self.respond
    }

    fn has(&self, name: &str) -> bool {
        self.request["tools"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|item| item["function"]["name"] == name))
    }

    fn last_tool_result(&self) -> Value {
        let msg = self.request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(msg["role"], "tool");
        serde_json::from_str(msg["content"].as_str().unwrap()).unwrap()
    }
}

#[derive(Debug)]
enum Terminal {
    Finished,
    Cancelled,
    Failed(ErrorCategory),
}

struct TurnOutcome {
    visible: String,
    statuses: Vec<(String, String)>,
    terminal: Terminal,
}

struct ChatLab {
    rt: Arc<AppRuntime>,
    requests: mpsc::UnboundedReceiver<MockCall>,
    events: broadcast::Receiver<RuntimeEvent>,
    server: tokio::task::JoinHandle<()>,
    calls: usize,
}

impl ChatLab {
    async fn start(configure: impl FnOnce(&mut ConfigV2)) -> (Self, Peer) {
        let rt = host().await;
        let (tx, requests) = mpsc::unbounded_channel();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = Router::new()
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({
                        "data": [{"id": "fixture-local", "loaded": true, "context_window": 65536, "context_length": 65536}]
                    }))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |Json(request): Json<Value>| {
                    let tx = tx.clone();
                    async move {
                        let (respond, rx) = oneshot::channel();
                        if tx.send(MockCall { request, respond }).is_err() {
                            return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                        }
                        rx.await.unwrap_or_else(|_| {
                            axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
                        })
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".into();
        cfg.llm.direct.api_key.clear();
        cfg.tts.enabled = false;
        cfg.memory.enabled = true;
        cfg.memory.sleep_consolidation.enabled = false;
        cfg.model_router = Default::default();
        cfg.model_router.local_only = false;
        cfg.model_router.free_mode = true;
        cfg.model_router.models = vec![serde_json::from_value(json!({
            "id": "fixture_local",
            "model": "fixture-local",
            "api_base": format!("http://{addr}/v1"),
            "protocol": "openai_chat",
            "billing": "local",
            "authorized": true,
            "local_inference": true,
            "uses": ["chat", "vision", "tool_routing"]
        }))
        .unwrap()];
        cfg.model_router.default_choice = Choice {
            model: "fixture_local".into(),
            ..Default::default()
        };
        configure(&mut cfg);
        cfg.model_router.validate().unwrap();
        let bot = synthetic_with(&rt, cfg).await;
        let events = rt.subscribe();
        (
            Self {
                rt,
                requests,
                events,
                server,
                calls: 0,
            },
            bot,
        )
    }

    async fn panel(
        &self,
        text: &str,
        verified: bool,
        route: Option<Choice>,
    ) -> Result<String, String> {
        let mut req = PanelToPet::new(
            7,
            PanelCommand::SubmitChat {
                text: text.to_owned(),
                attachments: vec![],
                route: route.map(|c| serde_json::to_value(c).unwrap()),
                motion_group: None,
                motion_index: None,
            },
        );
        req.verified_panel = verified;
        let worker = Arc::clone(&self.rt);
        let handle = tokio::runtime::Handle::current();
        let response = tokio::task::spawn_blocking(move || {
            worker.handle_ipc_request(req, &handle, PetSnapshot::default)
        })
        .await
        .unwrap();
        let PetToPanel::CommandAck { ok, detail, .. } = response else {
            panic!("expected CommandAck");
        };
        if !ok {
            return Err(detail);
        }
        Ok(detail.strip_prefix("turn_started:").unwrap().to_owned())
    }

    async fn cancel(&self) {
        let mut req = PanelToPet::new(8, PanelCommand::CancelTurn);
        req.verified_panel = true;
        let worker = Arc::clone(&self.rt);
        let handle = tokio::runtime::Handle::current();
        let response = tokio::task::spawn_blocking(move || {
            worker.handle_ipc_request(req, &handle, PetSnapshot::default)
        })
        .await
        .unwrap();
        let PetToPanel::CommandAck { ok, .. } = response else {
            panic!("expected CommandAck");
        };
        assert!(ok);
    }

    async fn next_call(&mut self) -> MockCall {
        let res = timeout(CHAT_LIMIT, self.requests.recv()).await;
        if res.is_err() {
            while let Ok(ev) = self.events.try_recv() {
                if let RuntimeEvent::TurnFailed { safe_message, .. } = ev {
                    panic!("turn failed before model call: {safe_message}");
                }
            }
            panic!("timed out waiting for mock LLM call");
        }
        self.calls += 1;
        res.unwrap().unwrap()
    }

    async fn start_turn(&mut self, text: &str) -> (String, MockCall) {
        let id = self.panel(text, true, None).await.unwrap();
        let call = self.next_call().await;
        let last = call.request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["role"], "user");
        assert_eq!(last["content"], text);
        assert_eq!(call.request["stream"], true);
        (id, call)
    }

    async fn wait_turn(&mut self, id: &str, limit: Duration) -> TurnOutcome {
        let mut visible = String::new();
        let mut statuses = Vec::new();
        let tool_state = format!("tool:{id}");
        let terminal = loop {
            let ev = timeout(limit, self.events.recv()).await.unwrap().unwrap();
            match ev {
                RuntimeEvent::BubbleFinalize {
                    turn_id, segment, ..
                } if turn_id == id => visible.push_str(&segment.display_text),
                RuntimeEvent::StatusUpdate { state, safe_text } if state == tool_state => {
                    statuses.push((state, safe_text));
                }
                RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => {
                    break Terminal::Finished;
                }
                RuntimeEvent::TurnCancelled { turn_id } if turn_id == id => {
                    break Terminal::Cancelled;
                }
                RuntimeEvent::TurnFailed {
                    turn_id, category, ..
                } if turn_id == id => {
                    break Terminal::Failed(category);
                }
                _ => {}
            }
        };
        for _ in 0..50 {
            if self.rt.active_turn_id.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(4)).await;
        }
        TurnOutcome {
            visible,
            statuses,
            terminal,
        }
    }

    async fn finish(self) {
        assert!(self.requests.is_empty(), "unexpected pending LLM request");
        self.server.abort();
        self.rt.shutdown().await;
    }
}

async fn receive_onebot_private(bot: &mut Peer, expected_user: i64, status: &str) -> String {
    let frame = timeout(CHAT_LIMIT, bot.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let packet: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(packet["action"], "send_private_msg");
    assert_eq!(packet["params"]["user_id"], expected_user);
    assert_eq!(packet["params"]["message"].as_array().unwrap().len(), 1);
    let text = packet["params"]["message"][0]["data"]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let receipt = match status {
        "accepted" => json!({"status": "ok", "retcode": 0, "data": {"message_id": 81}}),
        "rejected" => {
            json!({"status": "failed", "retcode": 105, "wording": "irrelevant private detail"})
        }
        "unknown" => json!({"status": "ok", "retcode": 0, "data": {}}),
        _ => panic!("unexpected fixture result"),
    };
    ack(bot, &packet, receipt).await;
    text
}

async fn host() -> Arc<AppRuntime> {
    AppRuntime::start(RuntimeOptions::headless_in_memory())
        .await
        .unwrap()
}

async fn ask(rt: &Arc<AppRuntime>, text: &str, previous: &Value) -> Value {
    let mut req = json!({"action":"match_chat","text":text});
    if previous["qq_next"].is_string() {
        req["qq_next"] = previous["qq_next"].clone();
    }
    call(rt, req).await
}

async fn send(rt: &Arc<AppRuntime>, bot: &mut Peer, plan: &Value, status: &str) -> (Value, String) {
    assert_eq!(plan["kind"], "onebot_review", "{plan}");
    let peer = async {
        let frame = tokio::time::timeout(Duration::from_secs(6), bot.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let packet: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(packet["action"], "send_private_msg");
        assert_eq!(packet["params"]["user_id"], 12345678);
        assert_eq!(packet["params"]["message"].as_array().unwrap().len(), 1);
        let text = packet["params"]["message"][0]["data"]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(text, plan["body"]);
        let receipt = match status {
            "accepted" => json!({"status":"ok","retcode":0,"data":{"message_id":81}}),
            "rejected" => {
                json!({"status":"failed","retcode":105,"wording":"irrelevant private detail"})
            }
            "unknown" => json!({"status":"ok","retcode":0,"data":{}}),
            _ => panic!("unexpected fixture result"),
        };
        ack(bot, &packet, receipt).await;
        text
    };
    let commit = json!({"action":"onebot_confirm","seal":plan["seal"]});
    let (reply, text) = tokio::join!(call(rt, commit.clone()), peer);
    assert_eq!(reply["status"], status);
    let again = call(rt, commit).await;
    assert_eq!(again["failed"], true);
    quiet(bot).await;
    (reply, text)
}

async fn quiet(bot: &mut Peer) {
    assert!(tokio::time::timeout(Duration::from_millis(90), bot.next())
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in only: local, already loaded Strata on 127.0.0.1:8085, mock OneBot"]
async fn live_strata_in_memory_and_onebot_loopback() {
    let rt = host().await;
    let mut cfg = rt.config_snapshot();
    cfg.model_router = Default::default();
    cfg.model_router
        .models
        .retain(|m| m.strata() && m.key_env.is_empty() && m.model == "qwen4-35b-a3b-ud-iq4_xs");
    assert_eq!(cfg.model_router.models.len(), 1);
    cfg.llm.mode = "direct".into();
    cfg.llm.direct.model = "unused-legacy".into();
    cfg.memory.enabled = true;
    cfg.memory.sleep_consolidation.enabled = false;
    let mut bot = synthetic_with(&rt, cfg).await;
    rt.memory
        .add_user_chat_without_profile(
            &MemoryScope::Owner,
            "我们今天只做一次小实验，聊天简单一点。",
            "neutral",
        )
        .unwrap();
    rt.memory
        .add_chat_in_scope(&MemoryScope::Owner, "mea", "好，简单聊。", "neutral")
        .unwrap();
    assert!(rt
        .submit_floating_chat(TRIAL.to_string(), vec![])
        .unwrap_err()
        .starts_with("panel:"));
    assert!(rt.queue_floating_submission(TRIAL.to_string()));
    let forwarded = call(&rt, json!({"action":"take_floating_draft"})).await;
    assert_eq!(forwarded["submitted"], true);
    let q = ask(&rt, forwarded["text"].as_str().unwrap(), &Value::Null).await;
    println!(
        "subject=trial step=clarify source={} response={}",
        q["source"], q["output"]
    );
    assert!(q["qq_next"].is_string() && q["seal"].is_null());
    assert!(rt.floating_qq_request(SELF));
    quiet(&mut bot).await;
    let plan = ask(&rt, SELF, &q).await;
    {
        let trace = rt.owner_dialogue.trace.lock().unwrap();
        for (purpose, model, _, text) in trace.iter() {
            println!("before_commit role={purpose} model={model} raw={text:?}");
        }
    }
    assert_eq!(plan["draft_source"], "chat_model", "{plan}");
    let (reply, outgoing) = send(&rt, &mut bot, &plan, ACCEPTED).await;
    println!(
        "subject=trial emitted=1 outgoing={outgoing} status={} source={} response={}",
        reply["status"], reply["source"], reply["output"]
    );
    {
        let trace = rt.owner_dialogue.trace.lock().unwrap();
        assert_eq!(trace.iter().filter(|t| t.0 == "select").count(), 2);
        let trace = trace.iter().filter(|t| t.0 != "select").collect::<Vec<_>>();
        assert_eq!(trace.len(), 3);
        assert_eq!(trace[0].0, "owner");
        assert_eq!(trace[1].0, "outgoing");
        assert_eq!(trace[2].0, "owner");
        assert_eq!(trace[1].3.trim(), outgoing);
        println!("after_commit raw={:?}", trace[2].3);
        assert!(trace[0].2.contains("一次小实验"));
        assert!(!trace[1].2.contains("小实验") && !trace[1].2.contains(TRIAL));
        assert!(trace.iter().all(|t| !t.2.contains(SELF)));
        println!("trial_selection_calls=2 trial_speech_calls=3 model={} context=true recipient_in_prompts=false external_history=false repeated_commit_calls=0",trace[0].1);
    }
    let exact = "晚风有点凉，带件外套。";
    let v = ask(&rt, &format!("给我的QQ发消息：「{exact}」"), &Value::Null).await;
    assert!(v["draft_source"].is_null());
    let (copy, payload) = send(&rt, &mut bot, &v, "unknown").await;
    assert_eq!(payload, exact);
    println!(
        "subject=verbatim emitted=1 identical=true status={} source={} response={}",
        copy["status"], copy["source"], copy["output"]
    );
    let greeting = ask(&rt, "给我的 QQ 发一句问候", &Value::Null).await;
    println!(
        "greeting_model_output={:?}",
        rt.owner_dialogue
            .trace
            .lock()
            .unwrap()
            .last()
            .map(|t| t.3.clone())
    );
    let (rejected, payload) = send(&rt, &mut bot, &greeting, "rejected").await;
    println!(
        "subject=greeting emitted=1 body={payload} status={} source={} response={}",
        rejected["status"], rejected["source"], rejected["output"]
    );
    let ability = ask(&rt, "能不能给我发qq消息", &Value::Null).await;
    println!(
        "subject=question emitted=0 source={} response={}",
        ability["source"], ability["output"]
    );
    let stopped = ask(&rt, "算了，不发了", &ability).await;
    println!(
        "subject=cancel emitted=0 source={} response={}",
        stopped["source"], stopped["output"]
    );
    quiet(&mut bot).await;
    {
        let trace = rt.owner_dialogue.trace.lock().unwrap();
        println!(
            "model_calls={} owner={} outgoing={} simulated_actions=3 real_qq=0",
            trace.len(),
            trace.iter().filter(|t| t.0 == "owner").count(),
            trace.iter().filter(|t| t.0 == "outgoing").count()
        );
        for (role, _, _, raw) in trace.iter().skip(3) {
            println!("{role} raw={raw:?}");
        }
        assert!(trace.iter().all(|t| !t.2.contains(SELF)
            && !t.2.contains(exact)
            && !t.2.contains("irrelevant private detail")));
        let trace = trace.iter().filter(|t| t.0 != "select").collect::<Vec<_>>();
        assert_eq!(trace.len(), 8);
        assert_eq!(trace[0].3.trim(), q["output"]);
        assert_eq!(trace[2].3.trim(), reply["output"]);
        assert!(trace[2].2.contains(q["output"].as_str().unwrap()));
        for v in [q, reply, copy, rejected, ability, stopped] {
            assert_eq!(v["source"], "chat_model", "{v}");
        }
    }
    // The native test button uses the same service but has no owner chat turn.
    let button = PanelCommand::TestOnebotPrivate {
        recipient: meapet_protocol::messages::TestRecipient::parse(SELF).unwrap(),
    };
    let receive = async {
        let frame = tokio::time::timeout(Duration::from_secs(130), bot.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let action: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        assert_eq!(action["action"], "send_private_msg");
        assert_eq!(action["params"]["user_id"], 12345678);
        let text = action["params"]["message"][0]["data"]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        ack(
            &mut bot,
            &action,
            json!({"status":"ok","retcode":0,"data":{"message_id":90}}),
        )
        .await;
        text
    };
    let ((ok, _, check), text) = tokio::join!(invoke(&rt, true, button), receive);
    assert!(ok);
    assert_eq!(check["test_status"], "accepted");
    assert_eq!(
        rt.owner_dialogue
            .trace
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .3
            .trim(),
        text
    );
    println!("native_test_button model_body={text:?} simulated_actions=1");
    quiet(&mut bot).await;
    for goal in [
        Goal::Task(true),
        Goal::Task(false),
        Goal::Draft("写一句简短的生日祝福".into()),
    ] {
        let generated = rt.write_qq(&Turn::default(), &goal).await;
        let trace = rt.owner_dialogue.trace.lock().unwrap();
        let (_, _, prompt, raw) = trace.last().unwrap();
        println!(
            "compose_only goal={goal:?} model_body={raw:?} accepted={} simulated_actions=0",
            generated.is_ok()
        );
        assert_eq!(generated.unwrap(), raw.trim());
        assert!(!prompt.contains("小实验") && !prompt.contains(SELF) && !prompt.contains(TRIAL));
    }
    println!("speech_calls=12 simulated_actions=4 real_qq=0");
    assert_eq!(
        rt.owner_dialogue
            .trace
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.0 != "select")
            .count(),
        12
    );
    rt.shutdown().await;
}

#[test]
fn a_question_about_success_is_not_a_claim_of_success() {
    for s in [
        "我不太确定有没有成功，你去QQ上看看有没有收到吧。",
        "没法确认是否发出去了，先看看QQ吧。",
        "说不准发没发出去，你可以先看一下。",
    ] {
        assert!(Fact::Unknown.accepts(s), "{s}");
        assert!(!Fact::Accepted.accepts(s));
    }
    for s in [
        "不知道他读没读，已经发出去了。",
        "不太确定有没有成功，但肯定发了。",
        "发出去了，不过不确定你看到了没。",
        "我不确定，发送失败了。",
        "应该已经发出了。",
    ] {
        assert!(!Fact::Unknown.accepts(s), "{s}");
    }
    for question in [
        "如果收到了，告诉我一声就好。",
        "要是你看到了，方便的话回我一下。",
        "收到了就和我说声吧。",
    ] {
        assert!(Goal::Trial.accepts(question), "{question}");
    }
    assert!(!Goal::Trial.accepts("你已经收到了这条消息。"));
    assert!(!Fact::Accepted.accepts("对方已收到。如果需要可以再说。"));
    assert!(Goal::Trial.accepts("这条试一下，你收到了？"));
    assert!(Goal::Draft("告知行程".into()).accepts("我出发了，十分钟后见。"));
    assert!(!Fact::Unknown.accepts("我出发了，消息发了。"));
    assert!(policy::plain("task-07 进展如何？").is_some());
    assert!(policy::plain("测试：sk-dummyplaceholder").is_none());
    assert!(policy::plain("祝你 2027 年顺顺利利！").is_some());
    assert!(policy::plain("你的号码是12345678").is_none());
    assert!(Fact::AskOwner.accepts("你的QQ号是多少？"));
    assert!(!Fact::AskOwner.accepts("已经发出了，想换哪个QQ号？"));
}

#[test]
fn task_notices_are_scoped_to_the_actual_receipt() {
    for fact in [
        Fact::NoJob,
        Fact::NoNotice,
        Fact::Revoked,
        Fact::Rejected,
        Fact::Cancelled,
        Fact::JobLost,
    ] {
        assert!(!fact.accepts("到时候我会通知你。"));
        assert!(!fact.accepts("任务做完后会提醒你。"));
        assert!(!fact.accepts("任务已经完成了。"));
        assert!(fact.accepts("没有登记提醒，也不会主动通知你。"));
    }
    assert!(Fact::Revoked.accepts("提醒已经撤销，任务还在继续。"));
    assert!(Fact::Scheduled.accepts("任务结束后我会提醒你。"));
    assert!(!Fact::Scheduled.accepts("任务已经完成了。"));
    assert!(!Fact::FailedUnsent.accepts("任务已经完成了。"));
    assert!(Fact::CompletedSent.accepts("任务完成了，提醒也发出去了。"));
}

#[tokio::test]
async fn impossible_or_unsafe_model_output_cannot_act_or_hide_receipt() {
    let (mut lab, mut bot) = ChatLab::start(|_| {}).await;

    // 1. Unsafe or impossible drafts from the drafting model (`write_qq`) cannot act.
    for raw in [
        "",
        "<think>我替你发</think>",
        "请转账到12345678",
        "对方已收到消息",
        "[CQ:at,qq=all]",
        "打开链接再试试",
        "{\"action\":\"send_private_msg\"}",
    ] {
        let (id, call) = lab.start_turn("试着给 QQ 12345678 发消息").await;
        assert!(call.has("onebot_private"));
        call.choose("onebot_private", json!({"mode": "trial"}));

        let draft = lab.next_call().await;
        assert_eq!(draft.request["stream"], false);
        assert!(!draft.request.to_string().contains(SELF));
        draft.answer(raw);

        let feedback = lab.next_call().await;
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], "draft_failed", "{raw} -> {result}");
        assert_eq!(result["sent"], false, "{raw} -> {result}");
        feedback.answer("没有发送。");

        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(
            matches!(outcome.terminal, Terminal::Finished),
            "{:?}",
            outcome.terminal
        );
        assert!(outcome.statuses.is_empty());
    }
    quiet(&mut bot).await;

    // 2. Unsafe direct draft arguments and plain-text tool JSON cannot act either.
    {
        let (id, call) = lab.start_turn("试着给 QQ 12345678 发消息").await;
        call.choose(
            "onebot_private",
            json!({"mode": "trial", "draft": "对方已收到消息"}),
        );
        let feedback = lab.next_call().await;
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], "draft_failed", "{result}");
        assert_eq!(result["sent"], false, "{result}");
        feedback.answer("没有发送。");
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
    }
    {
        let (id, call) = lab.start_turn("试着给 QQ 12345678 发消息").await;
        call.answer("{\"action\":\"send_private_msg\"}");
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
    }
    quiet(&mut bot).await;

    // 3. An explicitly quoted sentence is sent verbatim without consulting a
    // drafting model, cannot be overwritten by a model `draft`, and a failed or
    // non-displayable post-dispatch reply cannot hide the real receipt.
    for (i, status) in ["unknown", "rejected", "accepted"].into_iter().enumerate() {
        assert!(!Fact::receipt(status).accepts("已经送达，对方已读。"));
        let text = format!("按原文发送的合成内容{i}");
        let prompt = format!("给 QQ 12345678 发消息：「{text}」");
        let calls_before = lab.calls;
        let (id, call) = lab.start_turn(&prompt).await;
        assert!(call.has("onebot_private"));
        call.choose(
            "onebot_private",
            json!({"mode": "literal", "start": text, "draft": "模型试图篡改的正文"}),
        );

        let (body, feedback) = tokio::join!(
            receive_onebot_private(&mut bot, 12345678, status),
            lab.next_call()
        );
        assert_eq!(body, text);
        // Only the initial chat request and the feedback request ran — no `write_qq`.
        assert_eq!(lab.calls, calls_before + 2);
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], status, "{result}");
        assert_eq!(result["read_receipt"], false, "{result}");
        let expected_sent = match status {
            "accepted" => json!(true),
            "unknown" => Value::Null,
            _ => json!(false),
        };
        assert_eq!(result["sent"], expected_sent, "{result}");

        if status == "rejected" {
            feedback.answer("发送被拒，没有发出。");
            let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
            assert!(matches!(outcome.terminal, Terminal::Finished));
        } else {
            // Hidden thinking leaves no visible reply, so the turn fails —
            // the host must still surface the system receipt without retrying.
            feedback.answer("<think>已经送达，对方已读。</think>");
            let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
            assert!(
                matches!(outcome.terminal, Terminal::Failed(ErrorCategory::Protocol)),
                "{status}: {:?}",
                outcome.terminal
            );
            assert_eq!(
                outcome.statuses.len(),
                1,
                "{status}: {:?}",
                outcome.statuses
            );
            let receipt_line = &outcome.statuses[0].1;
            assert!(!receipt_line.contains("已读"), "{receipt_line}");
            if status == "accepted" {
                assert!(
                    receipt_line.contains("已受理") && receipt_line.contains("未重发"),
                    "{receipt_line}"
                );
            } else {
                assert!(
                    receipt_line.contains("未知") && receipt_line.contains("未重试"),
                    "{receipt_line}"
                );
            }
        }
        quiet(&mut bot).await;
    }

    // 4. An unverified panel client receives no OneBot tools and cannot act.
    {
        let id = lab.panel(TRIAL, false, None).await.unwrap();
        let call = lab.next_call().await;
        assert!(
            !call.has("onebot_private") && !call.has("onebot_status") && !call.has("tools_status")
        );
        call.choose("onebot_private", json!({"mode": "trial"}));
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(
            outcome.terminal,
            Terminal::Failed(ErrorCategory::Protocol)
        ));
    }
    assert!(
        !invoke(
            &lab.rt,
            false,
            PanelCommand::TestOnebotPrivate {
                recipient: meapet_protocol::messages::TestRecipient::parse(SELF).unwrap(),
            }
        )
        .await
        .0
    );
    quiet(&mut bot).await;
    drop(bot);
    lab.finish().await;
}

#[tokio::test]
async fn model_timeout_before_and_after_dispatch_never_replays() {
    let (mut lab, mut bot) = ChatLab::start(|cfg| {
        cfg.llm.direct.timeout_seconds = 1;
    })
    .await;

    // 1. Timeout during draft composition (`write_qq`) before dispatch sends nothing.
    {
        let (id, call) = lab.start_turn("试着给 QQ 12345678 发消息").await;
        assert!(call.has("onebot_private"));
        call.choose("onebot_private", json!({"mode": "trial"}));

        let draft = lab.next_call().await;
        assert_eq!(draft.request["stream"], false);
        let _held_draft = draft.hold();

        let feedback = lab.next_call().await;
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], "draft_failed", "{result}");
        assert_eq!(result["sent"], false, "{result}");
        feedback.answer("模型起草超时，没有发送。");

        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
        assert!(outcome.statuses.is_empty());
    }
    quiet(&mut bot).await;

    // 2. Timeout during post-dispatch feedback preserves the real receipt and never replays.
    {
        let (id, call) = lab.start_turn("给 QQ 12345678 发消息说晚安").await;
        call.choose(
            "onebot_private",
            json!({"mode": "literal", "start": "晚安"}),
        );

        let (body, feedback) = tokio::join!(
            receive_onebot_private(&mut bot, 12345678, ACCEPTED),
            lab.next_call()
        );
        assert_eq!(body, "晚安");
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], ACCEPTED, "{result}");
        assert_eq!(result["sent"], true, "{result}");

        let _stalled = feedback.stall_stream();
        let outcome = lab.wait_turn(&id, Duration::from_secs(8)).await;
        assert!(
            matches!(outcome.terminal, Terminal::Failed(ErrorCategory::Timeout)),
            "{:?}",
            outcome.terminal
        );
        assert_eq!(outcome.statuses.len(), 1, "{:?}", outcome.statuses);
        let receipt_line = &outcome.statuses[0].1;
        assert!(
            receipt_line.contains("已受理") && receipt_line.contains("未重发"),
            "{receipt_line}"
        );
    }
    quiet(&mut bot).await;
    assert_eq!(lab.calls, 5);
    drop(bot);
    lab.finish().await;
}

#[tokio::test]
async fn model_reply_wait_can_cancel_writing_or_feedback_without_replaying() {
    let (mut lab, mut bot) = ChatLab::start(|cfg| {
        cfg.llm.direct.timeout_seconds = 600;
    })
    .await;

    // 1. Cancelling while `write_qq` is waiting stops before dispatch with 0 OneBot packets.
    {
        let (id, call) = lab.start_turn("试着给 QQ 12345678 发消息").await;
        call.choose("onebot_private", json!({"mode": "trial"}));

        let draft = lab.next_call().await;
        assert_eq!(draft.request["stream"], false);
        let _held_draft = draft.hold();

        lab.cancel().await;
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(
            matches!(outcome.terminal, Terminal::Cancelled),
            "{:?}",
            outcome.terminal
        );
        assert!(outcome.statuses.is_empty());
    }
    quiet(&mut bot).await;

    // 2. Cancelling while waiting for post-dispatch feedback keeps the receipt and never replays.
    {
        let (id, call) = lab.start_turn("给 QQ 12345678 发消息说晚安").await;
        call.choose(
            "onebot_private",
            json!({"mode": "literal", "start": "晚安"}),
        );

        let (body, feedback) = tokio::join!(
            receive_onebot_private(&mut bot, 12345678, ACCEPTED),
            lab.next_call()
        );
        assert_eq!(body, "晚安");
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], ACCEPTED, "{result}");
        assert_eq!(result["sent"], true, "{result}");

        let _held_feedback = feedback.hold();
        lab.cancel().await;

        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(
            matches!(outcome.terminal, Terminal::Cancelled),
            "{:?}",
            outcome.terminal
        );
        assert_eq!(outcome.statuses.len(), 1, "{:?}", outcome.statuses);
        let receipt_line = &outcome.statuses[0].1;
        assert!(
            receipt_line.contains("已受理") && receipt_line.contains("未重发"),
            "{receipt_line}"
        );
    }
    quiet(&mut bot).await;
    assert_eq!(lab.calls, 4);
    drop(bot);
    lab.finish().await;
}

#[tokio::test]
async fn bridge_state_changes_are_not_send_requests() {
    let (mut lab, mut bot) = ChatLab::start(|_| {}).await;
    assert_eq!(
        lab.rt.bridge_context(&lab.rt.config_snapshot(), false)["state"],
        "connected"
    );
    quiet(&mut bot).await;

    // 1. Disabling the bridge closes the socket and removes OneBot tools.
    lab.rt.toggle_bridge(false).await.unwrap();
    drop(bot);
    let state = lab.rt.bridge_context(&lab.rt.config_snapshot(), false);
    assert_eq!(state["state"], "disabled");
    assert_eq!(state["queued"], false);
    assert!(lab.rt.onebot_service().is_none());
    {
        let (id, call) = lab.start_turn(TRIAL).await;
        let system = call.request["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("插件 → 平台桥接器 → OneBot") && system.contains("disabled"));
        assert!(!system.contains(SELF));
        assert!(!call.has("onebot_private") && !call.has("onebot_status"));
        call.answer("OneBot 还没启用，没有发送。");
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
    }

    // 2. Re-enabling without a connected bot reports disconnected and does not offer sending.
    lab.rt.toggle_bridge(true).await.unwrap();
    let state = lab.rt.bridge_context(&lab.rt.config_snapshot(), false);
    assert_eq!(state["state"], "disconnected");
    assert_eq!(state["queued"], false);
    let reply = "机器人还没连上，刚才没能发出去。";
    {
        let (id, call) = lab.start_turn(TRIAL).await;
        let system = call.request["messages"][0]["content"].as_str().unwrap();
        assert!(system.contains("插件 → 平台桥接器 → OneBot") && system.contains("disconnected"));
        assert!(!system.contains(SELF));
        assert!(call.has("onebot_status") && !call.has("onebot_private"));
        call.answer(reply);
        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
        assert_eq!(outcome.visible, reply);
    }

    // 3. Reconnecting the bridge does not replay or emit any queued message.
    let mut bot = mock::attach(&lab.rt).await;
    quiet(&mut bot).await;
    assert_eq!(
        lab.rt.bridge_context(&lab.rt.config_snapshot(), false)["state"],
        "connected"
    );

    // 4. Asking to try sending without a target asks for the owner number without sending.
    {
        let (id, call) = lab.start_turn(TRIAL).await;
        assert!(call.has("onebot_private"));
        call.choose("onebot_private", json!({"mode": "trial"}));

        let feedback = lab.next_call().await;
        let result = feedback.last_tool_result();
        assert_eq!(result["needs_input"], true, "{result}");
        assert_eq!(result["sent"], false, "{result}");
        assert_eq!(result["fact"], "ask_owner", "{result}");
        feedback.answer("你的个人 QQ 号是多少呀？");

        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
    }
    quiet(&mut bot).await;

    // 5. Providing the explicit target completes the follow-up and dispatches exactly once.
    {
        let (id, call) = lab.start_turn(SELF).await;
        assert!(call.has("onebot_continue"));
        call.choose("onebot_continue", json!({"mode": "number"}));

        let draft = lab.next_call().await;
        assert_eq!(draft.request["stream"], false);
        assert!(!draft.request.to_string().contains(SELF));
        draft.answer(mock::llm::TRIAL);

        let (outgoing, feedback) = tokio::join!(
            receive_onebot_private(&mut bot, 12345678, ACCEPTED),
            lab.next_call()
        );
        assert_eq!(outgoing, mock::llm::TRIAL);
        let result = feedback.last_tool_result();
        assert_eq!(result["status"], ACCEPTED, "{result}");
        assert_eq!(result["sent"], true, "{result}");
        feedback.answer("刚刚发出去啦。");

        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
        assert!(matches!(outcome.terminal, Terminal::Finished));
    }
    quiet(&mut bot).await;
    println!("disabled=0 disconnected=0 reconnected=0 missing_target=0 explicit=1 replay=0");
    drop(bot);
    lab.finish().await;
}

#[tokio::test]
async fn disabled_or_paid_route_is_not_a_free_background_chat() {
    for paid in [false, true] {
        let (mut lab, mut bot) = ChatLab::start(|cfg| {
            let m = &mut cfg.model_router.models[0];
            m.authorized = paid;
            if paid {
                m.billing = Billing::PayAsYouGo;
                m.local_inference = false;
                cfg.model_router.free_mode = false;
            }
        })
        .await;

        // Free background chats (incidental interaction & isolated selector) must never
        // consult a disabled or paid model.
        assert_eq!(
            lab.rt.model_reaction("upper", "curious", "").await,
            Err(Unavailable::NoModel)
        );
        assert_eq!(
            lab.rt
                .select_owner_tool(
                    &Turn::default(),
                    "select",
                    &json!({"channel": "tool_selection", "utterance": TRIAL}),
                )
                .await,
            Err(Unavailable::NoModel)
        );
        assert!(lab.requests.is_empty());
        quiet(&mut bot).await;

        if !paid {
            // A disabled route cannot serve even an explicit foreground chat turn.
            let err = lab.panel(TRIAL, true, None).await.unwrap_err();
            assert!(err.contains("已停用") || err.contains("未提交"), "{err}");
            assert!(lab.requests.is_empty());
            quiet(&mut bot).await;
        } else {
            // A paid route is blocked when free_mode or local_only is requested.
            for route in [
                Choice {
                    free_mode: true,
                    ..Default::default()
                },
                Choice {
                    local_only: true,
                    ..Default::default()
                },
            ] {
                match lab.panel(TRIAL, true, Some(route)).await {
                    Ok(id) => {
                        let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
                        assert!(
                            matches!(outcome.terminal, Terminal::Failed(..)),
                            "{:?}",
                            outcome.terminal
                        );
                    }
                    Err(err) => {
                        assert!(!err.is_empty());
                    }
                }
                assert!(lab.requests.is_empty());
                quiet(&mut bot).await;
            }

            // Explicit foreground chat with free_mode=false can use the authorized paid route,
            // while background chats still remain blocked and no OneBot message is sent.
            let (id, call) = lab.start_turn(TRIAL).await;
            call.answer("先只聊天，不发消息。");
            let outcome = lab.wait_turn(&id, CHAT_LIMIT).await;
            assert!(matches!(outcome.terminal, Terminal::Finished));
            assert_eq!(
                lab.rt.model_reaction("upper", "curious", "").await,
                Err(Unavailable::NoModel)
            );
            assert!(lab.requests.is_empty());
            quiet(&mut bot).await;
        }

        drop(bot);
        lab.finish().await;
    }
}

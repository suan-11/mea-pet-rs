//! Test-only OpenAI-compatible endpoint, never linked into the desktop app.
use axum::{
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
pub const TRIAL: &str = "模拟试通信，你能看见这条消息吗？";
pub const TASK_OK: &str = "任务已经做好了，回桌宠看看吧。";
pub const TASK_ERROR: &str = "这项任务没能完成，回来看看吧。";

#[derive(Clone, Default)]
pub struct Fixture {
    /// Keep private planner requests separate from user-facing speech.
    pub selections: Arc<Mutex<Vec<Value>>>,
    pub decisions: Arc<Mutex<VecDeque<Value>>>,
    pub requests: Arc<Mutex<Vec<Value>>>,
    pub replies: Arc<Mutex<VecDeque<String>>>,
}
// Scripted choices for this suite's synthetic turns only. Assertions on
// actions below test the host, never a production language model.
fn example_choice(state: &Value) -> Value {
    let raw = state["utterance"].as_str().unwrap_or("");
    let s = raw.to_ascii_lowercase().replace(char::is_whitespace, "");
    let pending = state["pending"].is_string();
    let (tool, mode, start) = match s.as_str() {
        "第二个" => ("onebot_continue", "choose", ""),
        "撤销qq通知" => ("onebot_notify", "revoke", ""),
        "清除我的通知qq" => ("onebot_address", "forget", ""),
        "今天就不发这个了" | "先不发" | "算了" | "刚才不算，取消吧" => {
            ("onebot_cancel", "cancel", "")
        }
        "你能主动给qq发消息吗？" | "你能发qq吗？" => ("onebot_status", "status", ""),
        "能不能给我发qq消息" | "你能不能给我的qq发消息？" => {
            ("onebot_status", "can_send", "")
        }
        "那试试看" => ("onebot_continue", "trial", ""),
        "就发一句晚安吧" => ("onebot_continue", "literal", "晚安"),
        "改成明天10点见" => ("onebot_continue", "literal", "明天"),
        "给我发“今晚吃面”" => ("onebot_continue", "literal", "今晚"),
        "给我发“明天见”" => ("onebot_continue", "literal", "明天"),
        "[材料仅保留在宿主]" => ("onebot_continue", "literal", "开会"),
        _ if s.starts_with("内容是") => ("onebot_continue", "literal", "给"),
        _ if s.contains("做完") => ("onebot_notify", "subscribe", ""),
        _ if s.contains("换成") => ("onebot_continue", "replace", ""),
        _ if pending && s.contains("[号码已隐藏]") && !s.contains("发消息") => {
            ("onebot_continue", "number", "")
        }
        _ if s.contains("试") && s.contains("qq") => ("onebot_private", "trial", ""),
        _ if s.contains("qq") || s.starts_with("私聊") => {
            let group = s.contains("群");
            let mode = if s.contains("[原文]") || s.contains("说") || s.contains('：') {
                "literal"
            } else {
                "ask"
            };
            (
                if group {
                    "onebot_group"
                } else {
                    "onebot_private"
                },
                mode,
                "",
            )
        }
        _ => ("chat", "", ""),
    };
    json!({"tool":tool,"mode":mode,"start":start})
}
async fn respond(fixture: Fixture, body: Value) -> Json<Value> {
    let v = body["messages"].as_array().unwrap().last().unwrap();
    let state: Value = serde_json::from_str(v["content"].as_str().unwrap()).unwrap_or_default();
    if state["channel"] == "tool_selection" {
        fixture.selections.lock().unwrap().push(body);
        let choice = fixture
            .decisions
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| example_choice(&state));
        return Json(
            json!({"choices":[{"message":{"role":"assistant","content":choice.to_string()},"finish_reason":"stop"}]}),
        );
    }
    fixture.requests.lock().unwrap().push(body);
    let text = fixture
        .replies
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or_else(|| {
            match state["goal"]
                .as_str()
                .or(state["event"].as_str())
                .unwrap_or("")
            {
                "trial" => TRIAL,
                "greeting" => "最近过得怎么样呀？",
                "draft" => "新的一天，愿你事事顺心！",
                "task_done" => TASK_OK,
                "task_failed" => TASK_ERROR,
                "ask_owner" => "你的个人 QQ 号是多少呀？",
                "ask_recipient" => "对方的 QQ 号是多少？",
                "ask_group" => "想发到哪个群？",
                "ask_body" => "想让我说什么？",
                "ask_material" => "要处理哪些材料呢？",
                "choose_job" | "choose_revoke" => "是哪一项任务呀？",
                "accepted" => "刚刚发出去啦。",
                "rejected" => "没发出去，检查一下好友关系吧。",
                "unknown" => "我不确定这条发没发成，先看下 QQ 吧。",
                "offline" => "QQ 没连上，先检查一下连接吧。",
                "can_send" => "可以呀，你想发点什么？",
                "connected" => "QQ 已连接。",
                "private_off" => "私聊已关闭，没发出去。",
                "group_off" => "群聊已关闭，没发出去。",
                "cancelled" => "已经取消啦，这条不发了。",
                "duplicate" => "没再发，刚处理过啦。",
                "remembered" => "这次记下你的通知目标了。",
                "forgotten" => "已经忘掉这个号码了。",
                "scheduled" | "already_scheduled" => "任务结束后我会提醒你。",
                "revoked" => "已撤销提醒，任务还在继续。",
                "job_cancelled" => "任务已取消，没发提醒。",
                "completed_sent" => "任务做好了，提醒也发出去了。",
                "failed_sent" => "任务未成功，提醒发出去了。",
                "completed_unsent" => "任务完成，提醒未发送。",
                "failed_unsent" => "任务未成功，提醒未发送。",
                _ => "这条先不发了。",
            }
            .into()
        });
    if text == "DELAY" {
        tokio::time::sleep(std::time::Duration::from_secs(32)).await;
    }
    Json(
        json!({"choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}]}),
    )
}
pub async fn install(cfg: &mut meapet_config::ConfigV2) -> Fixture {
    let fixture = Fixture::default();
    let state = fixture.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                Json(json!({"data":[{"id":"fixture-local","loaded":true,"context_length":8192}]}))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(body): Json<Value>| respond(state.clone(), body)),
        );
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    cfg.llm.mode = "direct".into();
    cfg.tts.enabled = false;
    cfg.model_router = Default::default();
    cfg.model_router.models.retain(|m| m.strata());
    let m = &mut cfg.model_router.models[0];
    m.model = "fixture-local".into();
    m.api_base = format!("http://{addr}/v1");
    fixture
}

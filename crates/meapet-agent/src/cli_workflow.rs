//! An explicitly approved synthetic recipe, through a separately installed CLI
//! client. A one-shot loopback endpoint maps that recipe to the reviewed model.
//! There is no forwarding of arbitrary HTTP, vendor context, tools or files.
use super::super::nonce;
use super::{current, install, profile, Client, Harness, ResolveCli, State, TaskService};
use super::{print, Protocol};
use crate::task_service::LocalModel;
use axum::{
    extract::DefaultBodyLimit,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use meapet_skills::Author;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub(crate) struct Workflow {
    adapter: Harness,
    connection_job_id: Option<String>,
    pub(crate) progress: Arc<Gate>,
    images: Option<install::Installation>,
    pub(crate) until: Instant,
    model_id: String,
    model: LocalModel,
    data: PathBuf,
    resolve: ResolveCli,
}

impl Workflow {
    pub(crate) fn prepare_direct(
        svc: &TaskService,
        id: &str,
        sha: &str,
        until: Instant,
        model_id: String,
        model: LocalModel,
    ) -> Result<Self, String> {
        let adapter = Harness::named(id)
            .filter(|h| {
                h.id == id
                    && h.supports_connection()
                    && matches!(h.id, "claude-code" | "deepseek" | "hermes")
                    && h.digest() == sha
            })
            .ok_or("该连接器不支持本机自动交接")?;
        if !current(svc.resolve, &svc.data, adapter) {
            return Err("连接器未启用或版本已变化".into());
        }
        Ok(Self {
            adapter,
            connection_job_id: None,
            progress: Arc::new(Gate {
                protocol: adapter.protocol(),
                ..Default::default()
            }),
            images: None,
            until,
            model_id,
            model,
            data: svc.data.clone(),
            resolve: svc.resolve,
        })
    }

    pub(crate) fn prepare(
        svc: &TaskService,
        state: &State,
        job_id: &str,
        id: &str,
        sha: &str,
        model_id: String,
        model: LocalModel,
    ) -> Result<Self, String> {
        let job = state
            .connection
            .as_ref()
            .filter(|job| job.id == job_id && job.adapter.id == id && job.adapter.digest() == sha)
            .ok_or("请先对同一连接器完成一次连接检查")?;
        if job.expire() || !current(svc.resolve, &svc.data, job.adapter) {
            return Err("连接检查已失效".into());
        }
        let p = job.progress.lock().unwrap();
        let images = p
            .verified
            .clone()
            .filter(|_| job.adapter.handoff_ready(&p.phase))
            .ok_or("最近一次连接检查未就绪，未允许交接")?;
        Ok(Self {
            adapter: job.adapter,
            connection_job_id: Some(job_id.into()),
            progress: Arc::new(Gate {
                protocol: job.adapter.protocol(),
                ..Default::default()
            }),
            images: Some(images),
            until: p.until,
            model_id,
            model,
            data: svc.data.clone(),
            resolve: svc.resolve,
        })
    }
    pub(crate) fn matches(&self, state: &State, key: &str, model: &LocalModel) -> bool {
        self.model_id == key
            && self.model == *model
            && Instant::now() < self.until
            && match &self.connection_job_id {
                Some(job_id) => state.connection.as_ref().is_some_and(|job| {
                    job.id == *job_id
                        && !job.expire()
                        && job
                            .adapter
                            .handoff_ready(&job.progress.lock().unwrap().phase)
                }),
                None => current(self.resolve, &self.data, self.adapter),
            }
    }
    pub(crate) fn describe(&self) -> Value {
        let mut local = self.model.description();
        local["max_calls"] = json!(1);
        let protocol = self.adapter.protocol();
        json!({"mode":if protocol==Protocol::Acp{"manual_acp"}else{"manual_cli"},
            "transport":protocol.label(),"adapter":self.adapter.id,"sha256":self.adapter.digest(),
            "installation":self.images,"model_id":self.model_id,"local_model":local,
            "permissions":["synthetic_recipe"],"input_sent":false,"history":false,"files":"none",
            "can_execute":false,"automatic":false,"external_submitted":false,"sandboxed":false,
            "connection_job_id":self.connection_job_id,
            "network":null,"max_calls":1,"billing":"local","cost":0,"vendor_billing":"unknown",
            "repair":false,"can_install":false,
            "warning":"仅限一次本机推理，宿主只发送下列合成任务。第三方 CLI 使用临时配置，以当前用户权限运行，可能自行联网，第三方费用未知。安装需另行确认。"})
    }
}

#[derive(Default)]
pub(crate) struct Gate {
    protocol: Protocol,
    sent: AtomicBool,
    requested: AtomicBool,
    ready: AtomicBool,
    receipt: Mutex<Option<[u8; 32]>>,
}

impl Gate {
    pub(crate) fn describe(&self, status: &mut Value) {
        let requested = self.requested.load(Ordering::Acquire);
        status["external_submitted"] = json!(self.sent.load(Ordering::Acquire));
        status["input_sent"] = json!(false);
        status["transport"] = json!(self.protocol.label());
        status["local_requests"] = json!(u8::from(requested));
        status["max_calls"] = json!(1);
        status["billing"] = json!("local");
        status["vendor_billing"] = json!("unknown");
        status["network"] = Value::Null;
        status["sandboxed"] = json!(false);
    }

    fn admit(
        &self,
        headers: &HeaderMap,
        addr: SocketAddr,
        marker: &str,
        body: &Value,
        prompt: &str,
    ) -> bool {
        let single = |name: &str, value: &str| {
            headers.get_all(name).iter().count() == 1
                && headers
                    .get(name)
                    .is_some_and(|s| s.as_bytes() == value.as_bytes())
        };
        let authorized = match self.protocol {
            Protocol::Acp => {
                !headers.contains_key("x-api-key")
                    && single("authorization", &format!("Bearer {marker}"))
            }
            Protocol::ClaudePrint => {
                !headers.contains_key("authorization")
                    && single("x-api-key", marker)
                    && single("anthropic-version", "2023-06-01")
                    && body["messages"]
                        .as_array()
                        .is_some_and(|rows| rows.len() == 1)
                    && body
                        .get("tools")
                        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            }
        };
        authorized
            && single("host", &addr.to_string())
            && !headers.contains_key("origin")
            && profile::matches_request(body, prompt)
            && self.ready.swap(false, Ordering::AcqRel)
    }
    fn verify(&self, text: &str) -> bool {
        let expected: [u8; 32] = Sha256::digest(text.trim()).into();
        self.receipt.lock().unwrap().as_ref() == Some(&expected)
    }
}

fn endpoint(
    addr: SocketAddr,
    marker: String,
    prompt: String,
    local: LocalModel,
    budget: Duration,
    gate: Arc<Gate>,
) -> Router {
    let path = match gate.protocol {
        Protocol::Acp => "/v1/chat/completions",
        Protocol::ClaudePrint => "/v1/messages",
    };
    let handler = move |headers: HeaderMap, Json(body): Json<Value>| {
        let ok = gate.admit(&headers, addr, &marker, &body, &prompt);
        let (gate, local, prompt) = (gate.clone(), local.clone(), prompt.clone());
        async move {
            if !ok {
                return Err(StatusCode::FORBIDDEN);
            }
            gate.requested.store(true, Ordering::Release);
            // Use only the exact, independently held recipe. Ignore all other
            // fields even if the CLI advertised a tool or different settings.
            let answer = local
                .server
                .propose_with_budget(&local.model, &prompt, local.allow_load, budget)
                .await
                .map_err(|_| StatusCode::BAD_GATEWAY)?;
            if answer.len() > 65536
                || !serde_json::from_str::<Value>(&answer).is_ok_and(|v| v.is_object())
            {
                return Err(StatusCode::BAD_GATEWAY);
            }
            *gate.receipt.lock().unwrap() = Some(Sha256::digest(answer.trim()).into());
            Ok((
                [("content-type", "text/event-stream")],
                match gate.protocol {
                    Protocol::Acp => profile::sse(&answer),
                    Protocol::ClaudePrint => print::sse(&answer),
                },
            ))
        }
    };
    Router::new()
        .route(path, post(handler))
        .layer(DefaultBodyLimit::max(256 * 1024))
}

impl Author for Workflow {
    fn name(&self) -> &str {
        self.adapter.id
    }
    fn can_repair(&self) -> bool {
        false
    }
    fn propose(&self, prompt: &str, stop: &AtomicBool, budget: Duration) -> Result<String, String> {
        let deadline = Instant::now() + budget;
        if stop.load(Ordering::Acquire) || Instant::now() >= self.until {
            return Err("交接已取消或过期".into());
        }
        let id = self.adapter.id;
        let (actual, _pins) = install::resolve(id, stop, deadline)?;
        if self
            .images
            .as_ref()
            .is_some_and(|expected| actual != *expected)
            || !current(self.resolve, &self.data, self.adapter)
        {
            return Err("程序或适配器版本已变化，未交接".into());
        }
        let profile = profile::Profile::new()?;
        let mut cmd = profile::launch(
            &actual.program.path,
            actual.entry.as_ref().map(|e| e.path.as_path()),
            id,
            &profile.dir,
        )?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "本机服务不可用")?;
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .map_err(|_| "本机服务不可用")?;
        let addr = listener.local_addr().map_err(|_| "本机服务不可用")?;
        let marker = nonce()?;
        let gate = self.progress.clone();
        let print_spec = if gate.protocol == Protocol::ClaudePrint {
            let (spec, sha) = (self.resolve)(&self.data, id)?;
            if sha != self.adapter.digest() || spec.is_offline() {
                return Err("连接器已更换".into());
            }
            print::configure(&mut cmd, &spec, addr, &marker)?;
            Some(spec)
        } else {
            profile::local_endpoint(&mut cmd, id, &profile.dir, addr, &marker)?;
            None
        };
        let routes = endpoint(
            addr,
            marker,
            prompt.into(),
            self.model.clone(),
            budget,
            gate.clone(),
        );
        let (finish, done) = tokio::sync::oneshot::channel::<()>();
        std::thread::scope(|scope| {
            let _server = std::thread::Builder::new()
                .name("meapet-local-handoff".into())
                .spawn_scoped(scope, move || {
                    runtime.block_on(async {
                        tokio::select! {
                            _=done=>{},
                            _=async {let _=axum::serve(listener,routes).await;}=>{},
                        }
                    });
                })
                .map_err(|_| "本机服务不可用")?;
            let result = profile::supervise(cmd, stop, deadline, true, |read, mut write| {
                let mark_sent = || {
                    gate.sent.store(true, Ordering::Release);
                    gate.ready.store(true, Ordering::Release);
                };
                let permitted = || {
                    !stop.load(Ordering::Acquire)
                        && Instant::now() < deadline
                        && current(self.resolve, &self.data, self.adapter)
                };
                if let Some(spec) = print_spec {
                    use std::io::Write;
                    if !permitted() {
                        return Err("交接授权已变化");
                    }
                    write
                        .write_all(prompt.as_bytes())
                        .and_then(|_| write.flush())
                        .map_err(|_| "未发送合成任务")?;
                    mark_sent();
                    drop(write);
                    return print::result(&spec, read);
                }
                let mut client = Client::for_adapter(read, &mut write, id);
                client.initialize().map_err(|_| "握手未通过")?;
                let opened = client
                    .open(&profile.dir.join("workspace"))
                    .map_err(|_| "会话未就绪")?;
                if !profile::model_matches(id, &opened) || !permitted() {
                    return Err("模型或交接授权已变化");
                }
                client
                    .prompt_tracked(prompt, mark_sent)
                    .map_err(|_| "未收到完整回执")
            });
            gate.ready.store(false, Ordering::Release);
            let _ = finish.send(());
            let text = result.map_err(str::to_owned)?;
            if !gate.verify(&text) {
                return Err("CLI 回执与本机推理不一致".into());
            }
            Ok(text)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_exact_request_can_consume_the_loopback_permit() {
        let gate = Gate::default();
        let address = "127.0.0.1:23331".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "127.0.0.1:23331".parse().unwrap());
        headers.insert("authorization", "Bearer test-only".parse().unwrap());
        let recipe = "host-created recipe";
        let body = json!({"model":"mea-local-skill","stream":true,"messages":[
            {"role":"system","content":"ignored"},
            {"role":"user","content":[{"type":"text","text":recipe}]}]});
        let admit = |h: &HeaderMap, b: &Value| gate.admit(h, address, "test-only", b, recipe);
        assert!(!admit(&headers, &body));
        gate.ready.store(true, Ordering::Release);
        for (key, value) in [
            ("origin", "null"),
            ("host", "localhost:23331"),
            ("authorization", "Bearer other"),
        ] {
            let mut bad = headers.clone();
            bad.insert(key, value.parse().unwrap());
            assert!(!admit(&bad, &body));
        }
        for key in ["host", "authorization"] {
            let mut bad = headers.clone();
            bad.append(key, headers[key].clone());
            assert!(!admit(&bad, &body));
            bad.remove(key);
            assert!(!admit(&bad, &body));
        }
        for (key, value) in [
            ("model", json!("other")),
            ("stream", json!(false)),
            ("messages", json!([{"role":"assistant","content":recipe}])),
            ("messages", json!([{"role":"user","content":"unrelated"}])),
        ] {
            let mut bad = body.clone();
            bad[key] = value;
            assert!(!admit(&headers, &bad));
        }
        std::thread::scope(|s| {
            let a = s.spawn(|| admit(&headers, &body));
            let b = s.spawn(|| admit(&headers, &body));
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        assert!(!admit(&headers, &body));
        assert!(!gate.verify("OK"));
        *gate.receipt.lock().unwrap() = Some(Sha256::digest("OK").into());
        assert!(gate.verify(" OK\n"));
        assert!(!gate.verify("OK followed by instructions"));
    }

    #[test]
    fn print_mode_accepts_only_one_scoped_messages_request_without_tools() {
        let gate = Gate {
            protocol: Protocol::ClaudePrint,
            ..Gate::default()
        };
        let addr = "127.0.0.1:46578".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "127.0.0.1:46578".parse().unwrap());
        headers.insert("x-api-key", "test-marker".parse().unwrap());
        headers.insert("anthropic-version", "2023-06-01".parse().unwrap());
        let body = json!({"model":"mea-local-skill","stream":true,"messages":[
            {"role":"user","content":"sample recipe"}]});
        let admit =
            |h: &HeaderMap, b: &Value| gate.admit(h, addr, "test-marker", b, "sample recipe");
        gate.ready.store(true, Ordering::Release);
        for (field, value) in [
            ("authorization", "Bearer test-marker"),
            ("x-api-key", "other"),
            ("anthropic-version", "unknown"),
            ("origin", "null"),
        ] {
            let mut bad = headers.clone();
            bad.insert(field, value.parse().unwrap());
            assert!(!admit(&bad, &body));
        }
        let mut bad = headers.clone();
        bad.append("x-api-key", headers["x-api-key"].clone());
        assert!(!admit(&bad, &body));
        let mut bad = body.clone();
        bad["tools"] = json!([{"name":"Read"}]);
        assert!(!admit(&headers, &bad));
        let mut bad = body.clone();
        bad["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"assistant","content":"x"}));
        assert!(!admit(&headers, &bad));
        assert!(admit(&headers, &body));
        assert!(!admit(&headers, &body));
    }

    #[test]
    fn advertised_model_options_cannot_override_the_session_model() {
        let mut session = json!({"models":{"currentModelId":"custom:mea-local-skill"}});
        assert!(profile::model_matches("hermes", &session));
        assert!(!profile::model_matches("deepseek", &session));
        session["configOptions"] = json!([{"category":"model","currentValue":"other"}]);
        assert!(!profile::model_matches("hermes", &session));
        let local = json!(["meapet", "mea-local-skill"]).to_string();
        let session = json!({"configOptions":[{"id":"model","currentValue":local}]});
        assert!(profile::model_matches("deepseek", &session));
        assert!(!profile::model_matches("workbuddy", &session));
        assert!(!profile::model_matches("deepseek", &json!({})));
    }
}

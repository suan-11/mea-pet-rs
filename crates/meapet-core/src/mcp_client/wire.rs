//! A short-lived outbound Streamable HTTP session. It handles replies to our
//! POSTs only. A server cannot ask the host to sample, read roots or run tools.
use super::{schema::Descriptor, Service};
use reqwest::{header, Method, RequestBuilder, Response, Url};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const SESSION: &str = "mcp-session-id";
const PROTOCOL: &str = "mcp-protocol-version";
const MAX_REPLY: usize = 384 * 1024;
const URL_ISSUE: &str =
    "请填写本机 MCP 的 HTTP 地址，例如 http://127.0.0.1:8765/mcp，不要包含凭据或参数。";
const MALFORMED: &str = "服务的 MCP 响应不完整或与请求不匹配。";
const CHANGED: &str = "服务身份或工具声明已变更。请刷新服务并重新核对，未发送材料。";
const NETWORK: &str = "无法连接本机 MCP 服务。请确认服务已启动并检查地址。";

pub(super) fn endpoint(value: &str, blocked_port: Option<u16>) -> Result<Url, String> {
    let raw = value.strip_prefix("http://").ok_or(URL_ISSUE)?;
    let (authority, path) = raw.split_once('/').unwrap_or((raw, ""));
    let addr: SocketAddr = authority.parse().map_err(|_| URL_ISSUE)?;
    if !matches!(
        addr.ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST) | IpAddr::V6(Ipv6Addr::LOCALHOST)
    ) || addr.to_string() != authority
        || addr.port() < 1024
        || matches!(addr.port(), 8085 | 9222 | 11434)
        || path.len() > 192
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-~".contains(&b))
        || path.split('/').any(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                ".." | "."
                    | ".env"
                    | "access_token"
                    | "password"
                    | "token"
                    | "apikey"
                    | "api_key"
                    | "secret"
                    | "shutdown"
                    | "logout"
                    | "login"
                    | "authorize"
            ) || s.len() > 64
        })
    {
        return Err(URL_ISSUE.into());
    }
    if Some(addr.port()) == blocked_port {
        return Err("不能把 MeaPet 自己的控制端口接成外部服务。".into());
    }
    Url::parse(value).map_err(|_| URL_ISSUE.into())
}

struct Session {
    client: reqwest::Client,
    url: Url,
    version: Option<String>,
    session: Option<header::HeaderValue>,
    next: u32,
    active_call: Option<u32>,
}

impl Session {
    fn open(s: &Service, blocked_port: Option<u16>) -> Result<Self, String> {
        let url = endpoint(&s.url, blocked_port)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .http1_only()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| NETWORK)?;
        Ok(Self {
            client,
            url,
            version: None,
            session: None,
            next: 1,
            active_call: None,
        })
    }

    fn request(&self, method: Method) -> RequestBuilder {
        let mut req = self
            .client
            .request(method, self.url.clone())
            .header(header::ACCEPT, "application/json, text/event-stream");
        if let Some(v) = &self.version {
            req = req.header(PROTOCOL, v);
        }
        if let Some(id) = &self.session {
            req = req.header(SESSION, id);
        }
        req
    }

    async fn post(&self, msg: &Value) -> Result<Response, String> {
        let res = self
            .request(Method::POST)
            .json(msg)
            .send()
            .await
            .map_err(|_| NETWORK)?;
        match res.status().as_u16() {
            200..=299 => Ok(res),
            300..=399 => Err("本机 MCP 不跟随重定向。请直接填写服务端点。".into()),
            401 | 403 => Err("服务要求身份验证。当前仅支持不含凭据的本机 MCP。".into()),
            404 => Err("未找到 MCP 端点或会话已过期，请核对地址并刷新。".into()),
            _ => Err("本机 MCP 服务拒绝了请求，请检查服务状态。".into()),
        }
    }

    async fn notification(&self, method: &str, params: Value) -> Result<(), String> {
        self.post(&json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await?;
        Ok(())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        if method == "tools/call" {
            self.active_call = Some(id);
        }
        let res = self
            .post(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        if method == "initialize" {
            if let Some(header) = res.headers().get(SESSION) {
                let bytes = header.as_bytes();
                if bytes.is_empty()
                    || bytes.len() > 512
                    || !bytes.iter().all(|c| c.is_ascii_graphic())
                {
                    return Err(MALFORMED.into());
                }
                let mut session = header.clone();
                session.set_sensitive(true);
                self.session = Some(session);
            }
        }
        let msg = read_reply(res, id).await?;
        self.active_call = None;
        if msg.get("error").is_some() {
            return Err("本机 MCP 返回了请求错误。请检查工具是否可用及参数格式。".into());
        }
        msg.get("result")
            .filter(|v| v.is_object())
            .cloned()
            .ok_or_else(|| MALFORMED.into())
    }

    async fn discover(&mut self) -> Result<Catalog, String> {
        let hello = self
            .rpc(
                "initialize",
                json!({
                    "protocolVersion":VERSIONS[0],"capabilities":{},
                    "clientInfo":{"name":"meapet","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        let name = hello["serverInfo"]["name"]
            .as_str()
            .filter(|n| !n.is_empty() && n.len() <= 256)
            .ok_or(MALFORMED)?;
        if name
            .to_ascii_lowercase()
            .replace(['-', '_', ' '], "")
            .starts_with("meapet")
        {
            return Err("不能连接 MeaPet 自己提供的控制服务。".into());
        }
        if !hello["capabilities"]["tools"].is_object() {
            return Err("该 MCP 服务没有提供工具能力。".into());
        }
        let version = hello["protocolVersion"]
            .as_str()
            .filter(|v| VERSIONS.contains(v))
            .ok_or("MCP 协议版本不兼容，请检查服务版本。")?;
        self.version = Some(version.to_owned());
        self.notification("notifications/initialized", json!({}))
            .await?;
        let mut catalog = Catalog::default();
        let mut seen = BTreeSet::new();
        let mut params = json!({});
        let mut digest = Sha256::new();
        let mut signatures = Vec::new();
        digest.update(
            json!([name, hello["serverInfo"]["version"], version])
                .to_string()
                .as_bytes(),
        );
        for _ in 0..4 {
            let page = self.rpc("tools/list", params).await?;
            for item in page["tools"].as_array().ok_or(MALFORMED)? {
                let tool = item["name"].as_str().ok_or(MALFORMED)?;
                if !seen.insert(tool.to_ascii_lowercase()) {
                    return Err("同一服务返回了重复的工具名称，已暂停选择。".into());
                }
                if seen.len() > 64 {
                    return Err("该服务超过 64 个工具，请缩减后刷新。".into());
                }
                let description = item["description"].as_str().unwrap_or_default();
                if let Some(desc) = Descriptor::from_tool(tool, description, &item["inputSchema"]) {
                    signatures.push(json!([tool, description, item["inputSchema"]]).to_string());
                    catalog.tools.push(desc);
                }
            }
            if page["nextCursor"].is_null() {
                if catalog.tools.is_empty() {
                    return Err(
                        "服务没有可用工具。当前支持无参数或使用文本、数字、布尔参数的工具。".into(),
                    );
                }
                // Enumeration order can change between independent sessions.
                signatures.sort_unstable();
                for signature in signatures {
                    digest.update(signature.as_bytes());
                }
                catalog.identity = format!("{:x}", digest.finalize());
                return Ok(catalog);
            }
            let cursor = page["nextCursor"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or(MALFORMED)?;
            params = json!({"cursor":cursor});
        }
        Err("服务的工具分页过多，已停止读取。".into())
    }

    async fn close(&self) {
        if let Some(call) = self.active_call {
            let _ = timeout(
                Duration::from_millis(300),
                self.notification("notifications/cancelled", json!({"requestId":call})),
            )
            .await;
        }
        if self.session.is_some() {
            let _ = timeout(
                Duration::from_millis(300),
                self.request(Method::DELETE).send(),
            )
            .await;
        }
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    pub tools: Vec<Descriptor>,
    pub identity: String,
}

pub(super) async fn discover(
    s: &Service,
    blocked_port: Option<u16>,
    stop: &CancellationToken,
) -> Result<Catalog, String> {
    let mut http = Session::open(s, blocked_port)?;
    let result = tokio::select! {
        biased;
        _=stop.cancelled()=>Err("已停止刷新。".into()),
        r=timeout(Duration::from_secs(4),http.discover())=>r.unwrap_or_else(|_|Err("本机 MCP 连接超时，请检查服务后刷新。".into()))
    };
    http.close().await;
    result
}

pub(super) enum Outcome {
    Unavailable(String),
    Attempted(Result<String, String>),
}

pub(super) async fn call(
    s: &Service,
    blocked_port: Option<u16>,
    tool: &str,
    args: Value,
    stop: &CancellationToken,
) -> Outcome {
    let mut http = match Session::open(s, blocked_port) {
        Ok(http) => http,
        Err(e) => return Outcome::Unavailable(e),
    };
    // Recheck before the only POST carrying user material. An unavailable
    // endpoint invalidates selection. A tool's input error affects one job.
    let run = async {
        match timeout(Duration::from_secs(4), http.discover()).await {
            Err(_) => return Outcome::Unavailable("本机 MCP 连接超时，请检查服务后刷新。".into()),
            Ok(Err(e)) => return Outcome::Unavailable(e),
            Ok(Ok(fresh))
                if fresh.identity != s.identity
                    || !fresh
                        .tools
                        .iter()
                        .any(|t| t.name == tool && t.accepts(&args))
                    || stop.is_cancelled() =>
            {
                return Outcome::Unavailable(CHANGED.into())
            }
            Ok(Ok(_)) => (),
        }
        let result = http
            .rpc("tools/call", json!({"name":tool,"arguments":args}))
            .await;
        Outcome::Attempted(result.and_then(|value| result_text(&value)))
    };
    let result = tokio::select! {
        biased;
        _=stop.cancelled()=>Outcome::Attempted(Err("本次调用已取消。".into())),
        r=timeout(Duration::from_secs(32),run)=>r.unwrap_or_else(|_|Outcome::Attempted(Err("MCP 等待超时。请先检查服务端的执行状态，没有自动重试。".into())))
    };
    http.close().await;
    result
}

fn result_text(v: &Value) -> Result<String, String> {
    if v.get("isError").is_some_and(|e| e != false) {
        return Err("该工具报告执行失败，请核对参数和服务状态。".into());
    }
    let mut text = v["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["type"] == "text")
        .filter_map(|v| v["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() && v["structuredContent"].is_object() {
        text = v["structuredContent"].to_string();
    }
    if text.trim().is_empty() {
        return Err("工具没有返回可显示的文本结果。".into());
    }
    if text.len() > 32768 {
        return Err("工具返回的文本过长，无法在当前会话中展示。".into());
    }
    Ok(text)
}

fn response_message(data: &[u8], id: u32) -> Result<Option<Value>, String> {
    let message: Value = serde_json::from_slice(data).map_err(|_| MALFORMED)?;
    if message["jsonrpc"] != "2.0" {
        return Err(MALFORMED.into());
    }
    if message.get("id").is_none()
        && message["method"]
            .as_str()
            .is_some_and(|m| m.starts_with("notifications/"))
    {
        return Ok(None);
    }
    if message["id"] != id || message.get("method").is_some() {
        return Err(MALFORMED.into());
    }
    Ok(Some(message))
}

async fn read_reply(mut res: Response, id: u32) -> Result<Value, String> {
    let kind = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let sse = match kind.as_str() {
        "text/event-stream" => true,
        "application/json" => false,
        _ => return Err(MALFORMED.into()),
    };
    let mut received = 0;
    let mut buf = Vec::new();
    let mut event = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| NETWORK)? {
        received += chunk.len();
        if received > MAX_REPLY {
            return Err("MCP 响应超出大小限制，已经停止接收。".into());
        }
        if !sse {
            buf.extend_from_slice(&chunk);
            continue;
        }
        for b in chunk {
            if b != b'\n' {
                buf.push(b);
                continue;
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            if buf.is_empty() && !event.is_empty() {
                if let Some(msg) = response_message(&event, id)? {
                    return Ok(msg);
                }
                event.clear();
            } else if let Some(data) = buf.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                if !event.is_empty() {
                    event.push(b'\n');
                }
                event.extend_from_slice(data);
            }
            buf.clear();
        }
    }
    if sse {
        return Err(MALFORMED.into());
    }
    response_message(&buf, id)?.ok_or_else(|| MALFORMED.into())
}

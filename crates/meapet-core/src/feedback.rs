//! Opt-in, stateless click feedback. No conversation history, memory writes or tools.
use meapet_config::{resolve_env, ClickFeedbackConfig, ConfigV2};
use serde_json::{json, Value};
use std::time::Duration;

fn words(v: &Value) -> Vec<&str> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(4)
        .collect()
}

pub fn pick(cfg: &ClickFeedbackConfig, draw: u64) -> Option<&'static str> {
    if !cfg.enabled {
        return None;
    }
    let weights = cfg.extra.get("weights").unwrap_or(&Value::Null);
    let weight = |key: &str, default| weights[key].as_u64().unwrap_or(default).min(10000);
    let mut total = weight("preset", 100);
    let mut choices = vec![];
    for source in ["crawler", "poetry"] {
        let Some(v) = cfg.extra.get(source) else {
            continue;
        };
        if v["enabled"] != true {
            continue;
        }
        if source == "crawler" && words(&v["keywords"]).is_empty() {
            continue;
        }
        if source == "poetry"
            && !words(&v["sources"])
                .iter()
                .any(|s| matches!(*s, "hitokoto" | "wikisource"))
        {
            continue;
        }
        let w = weight(source, 0);
        if w > 0 {
            choices.push((total, source));
            total += w;
        }
    }
    if total == 0 {
        return None;
    }
    choices
        .into_iter()
        .rev()
        .find(|(start, _)| draw % total >= *start)
        .map(|(_, s)| s)
}

async fn request(builder: reqwest::RequestBuilder) -> Option<Value> {
    let mut response = builder.send().await.ok()?.error_for_status().ok()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 524288 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).ok()
}

fn clean(v: &Value, n: usize) -> String {
    v.as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(n)
        .collect()
}

fn matches_query(query: &str, title: &str, snippet: &str) -> bool {
    let compact = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<Vec<_>>()
    };
    let needle = compact(query);
    let len = needle.len().min(3);
    len > 0
        && [title, snippet].iter().any(|s| {
            compact(s)
                .windows(len)
                .any(|w| needle.windows(len).any(|n| w == n))
        })
}

fn attributed(text: String, from: String) -> Option<String> {
    if text.is_empty() {
        None
    } else if from.is_empty() {
        Some(text)
    } else {
        Some(format!("{text}——{from}"))
    }
}

// Production destinations are fixed. Keep endpoint injection private so
// protocol tests can run entirely on an ephemeral loopback listener.
struct Sources<'a> {
    quote: &'a str,
    library: &'a str,
    search: &'a str,
}
const DEFAULT_SOURCES: Sources<'static> = Sources {
    quote: "https://v1.hitokoto.cn/?c=i&encode=json",
    library: "https://zh.wikisource.org/w/api.php",
    search: "https://api.tavily.com/search",
};

async fn poetry(http: &reqwest::Client, v: &Value, urls: &Sources<'_>) -> Option<String> {
    for source in words(&v["sources"]) {
        match source {
            "hitokoto" => {
                if let Some(r) = request(http.get(urls.quote)).await {
                    let from = [clean(&r["from_who"], 40), clean(&r["from"], 60)]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("·");
                    if let Some(line) = attributed(clean(&r["hitokoto"], 120), from) {
                        return Some(line);
                    }
                }
            }
            "wikisource" => {
                for query in words(&v["keywords"]) {
                    let req = http.get(urls.library).query(&[
                        ("action", "query"),
                        ("list", "search"),
                        ("srsearch", query),
                        ("srnamespace", "0"),
                        ("srlimit", "3"),
                        ("format", "json"),
                    ]);
                    let Some(r) = request(req).await else {
                        continue;
                    };
                    for row in r["query"]["search"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .take(3)
                    {
                        let title = clean(&row["title"], 80);
                        let snippet = clean(&row["snippet"], 1000)
                            .replace("<span class=\"searchmatch\">", "")
                            .replace("</span>", "");
                        if matches_query(query, &title, &snippet) {
                            if snippet.is_empty() {
                                return Some(title);
                            }
                            return attributed(snippet.chars().take(120).collect(), title);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

async fn search_material(
    http: &reqwest::Client,
    cfg: &ConfigV2,
    v: &Value,
    _zone: &str,
    urls: &Sources<'_>,
) -> Option<String> {
    if cfg.llm.mode != "direct" {
        return None;
    }
    let raw = v["api_key"].as_str().unwrap_or_default().trim();
    let key = resolve_env(raw);
    if !raw.is_empty() && key.is_empty() {
        return None;
    }
    let mut req = http.post(urls.search).json(
        &json!({"query":words(&v["keywords"]).join(" "),"max_results":3,"search_depth":"basic"}),
    );
    req = if key.is_empty() {
        req.header("X-Tavily-Access-Mode", "keyless")
    } else {
        req.header("X-Tavily-Access-Mode", "standard")
            .bearer_auth(key)
    };
    let data = request(req).await?;
    let material = data["results"]
        .as_array()?
        .iter()
        .take(3)
        .map(|v| format!("{} {}", clean(&v["title"], 80), clean(&v["content"], 300)))
        .collect::<Vec<_>>()
        .join("\n");
    if material.trim().is_empty() {
        return None;
    }
    // This is data. Only the regular owner model may speak.
    Some(material)
}

pub async fn fetch(cfg: &ConfigV2, source: &str, zone: &str) -> Option<String> {
    if cfg.model_router.local_only || cfg.model_router.default_choice.local_only {
        return None;
    }
    fetch_from(cfg, source, zone, &DEFAULT_SOURCES).await
}

async fn fetch_from(
    cfg: &ConfigV2,
    source: &str,
    zone: &str,
    urls: &Sources<'_>,
) -> Option<String> {
    let v = cfg.click_feedback.extra.get(source)?;
    if !cfg.click_feedback.enabled || v["enabled"] != true {
        return None;
    }
    let http = reqwest::Client::builder()
        .user_agent("MeaPet/1.0")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .ok()?;
    tokio::time::timeout(Duration::from_secs(8), async {
        match source {
            "poetry" => poetry(&http, v, urls).await,
            "crawler" if !words(&v["keywords"]).is_empty() => {
                search_material(&http, cfg, v, zone, urls).await
            }
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_consent_and_respects_weight_boundaries() {
        let mut cfg:ClickFeedbackConfig=serde_json::from_value(json!({"weights":{"preset":2,"poetry":3,"crawler":2},"poetry":{"enabled":false,"sources":["hitokoto"]},"crawler":{"enabled":true,"keywords":[]}})).unwrap();
        assert_eq!(pick(&cfg, 3), None);
        cfg.extra.get_mut("poetry").unwrap()["enabled"] = true.into();
        assert_eq!(pick(&cfg, 1), None);
        assert_eq!(pick(&cfg, 2), Some("poetry"));
        assert_eq!(pick(&cfg, 5), None);
        cfg.extra.get_mut("crawler").unwrap()["keywords"] = json!(["春天"]);
        assert_eq!(pick(&cfg, 3), Some("crawler"));
        assert_eq!(pick(&cfg, 4), Some("poetry"));
        cfg.enabled = false;
        assert_eq!(pick(&cfg, 4), None);
    }
    #[tokio::test]
    async fn loopback_only_consent_returns_material_without_a_second_inference() {
        use axum::{
            extract::{OriginalUri, State},
            http::{HeaderMap, StatusCode},
            response::IntoResponse,
            Json, Router,
        };
        use std::sync::{Arc, Mutex};
        type Calls = Arc<Mutex<Vec<(String, HeaderMap, String)>>>;
        async fn reply(
            State(calls): State<Calls>,
            OriginalUri(uri): OriginalUri,
            headers: HeaderMap,
            body: String,
        ) -> impl IntoResponse {
            calls.lock().unwrap().push((uri.to_string(), headers, body));
            let data = match uri.path() {
                "/quote" => {
                    json!({"from_who":"测试作者", "from":"测试集", "hitokoto":"风吹树叶响。"})
                }
                "/library" => json!({"query":{"search":[
                    {"title":"无关结果","snippet":"下雨了"},
                    {"title":"小诗","snippet":"一片<span class=\"searchmatch\">树叶</span>。"}
                ]}}),
                "/search" => json!({"results":[{"title":"叶子", "content":"今天有风。"}]}),
                _ => return (StatusCode::BAD_GATEWAY, Json(json!({}))),
            };
            (StatusCode::OK, Json(data))
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Calls::default();
        let app = Router::new().fallback(reply).with_state(calls.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut endpoints = Sources {
            quote: &format!("{base}/quote"),
            library: &format!("{base}/library"),
            search: &format!("{base}/search"),
        };
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        cfg.llm.direct.protocol = "ollama_chat".into();
        cfg.llm.direct.model = "test-only".into();
        cfg.llm.direct.api_key.clear();
        cfg.llm.direct.api_base = base.clone();
        cfg.click_feedback = serde_json::from_value(json!({
            "enabled":true,
            "poetry":{"enabled":true,"sources":["hitokoto","wikisource"],"keywords":["树叶"]},
            "crawler":{"enabled":true,"keywords":["树叶", "风"],"api_key":"fixture-local"}
        }))
        .unwrap();
        cfg.model_router.local_only = true;
        assert!(fetch(&cfg, "poetry", "upper").await.is_none());
        assert!(fetch(&cfg, "crawler", "upper").await.is_none());
        cfg.model_router.local_only = false;
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(
            fetch_from(&cfg, "poetry", "upper", &endpoints)
                .await
                .as_deref(),
            Some("风吹树叶响。——测试作者·测试集")
        );
        let down = format!("{base}/unavailable");
        endpoints.quote = &down;
        assert_eq!(
            fetch_from(&cfg, "poetry", "upper", &endpoints)
                .await
                .as_deref(),
            Some("一片树叶。——小诗")
        );
        assert_eq!(
            fetch_from(&cfg, "crawler", "upper", &endpoints)
                .await
                .as_deref(),
            Some("叶子 今天有风。")
        );
        let before = calls.lock().unwrap().len();
        cfg.llm.mode = "agent".into();
        assert!(fetch_from(&cfg, "crawler", "upper", &endpoints)
            .await
            .is_none());
        cfg.click_feedback.enabled = false;
        assert!(fetch_from(&cfg, "poetry", "upper", &endpoints)
            .await
            .is_none());
        server.abort();
        let sent = calls.lock().unwrap();
        assert_eq!(before, 4);
        assert_eq!(sent.len(), before);
        assert!(sent[2].0.starts_with("/library?") && sent[2].0.contains("srsearch="));
        assert_eq!(sent[3].1["authorization"], "Bearer fixture-local");
        let search: Value = serde_json::from_str(&sent[3].2).unwrap();
        assert_eq!(search["query"], "树叶 风");
        assert!(!sent.iter().any(|c| c.0 == "/api/chat"));
    }

    #[test]
    fn poetry_requires_a_contiguous_match() {
        assert!(!matches_query("床前明月光", "四季歌", "打得鸳鸯各一方"));
        assert!(matches_query("静夜思", "静 夜 思", ""));
        assert!(matches_query("春江", "春江花月夜", ""));
        assert!(!matches_query("……", "春江花月夜", ""));
    }
}

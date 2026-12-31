//! Limits and input modalities are claims about one exact model, not inferences
//! from a model family, provider name, output capabilities or file size.
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelMetadata {
    pub runtime: Option<u32>,
    pub capacity: Option<u32>,
    pub output_limit: Option<u32>,
    pub vision: Option<bool>,
    pub hearing: Option<bool>,
    pub video: Option<bool>,
}

fn limit(n: &Value) -> Option<u32> {
    n.as_u64()
        .or_else(|| n.as_str()?.trim().parse().ok())
        .filter(|n| (1..=16_777_216).contains(n))
        .map(|n| n as u32)
}

fn input_flag(row: &Value, keys: &[&str], names: &[&str]) -> Option<bool> {
    for key in keys {
        if let Some(b) = row[*key]
            .as_bool()
            .or_else(|| row["capabilities"][*key].as_bool())
        {
            return Some(b);
        }
    }
    for inputs in [
        &row["architecture"]["input_modalities"],
        &row["input_modalities"],
    ] {
        if let Some(items) = inputs
            .as_array()
            .filter(|a| !a.is_empty() && a.iter().all(Value::is_string))
        {
            return Some(items.iter().any(|v| {
                names
                    .iter()
                    .any(|key| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(key)))
            }));
        }
    }
    // A tag list may be partial. An omitted tag is not a negative claim.
    row["capabilities"]
        .as_array()?
        .iter()
        .any(|v| names.iter().any(|key| v == key))
        .then_some(true)
}

impl ModelMetadata {
    pub fn context(&self) -> Option<u32> {
        self.runtime.or(self.capacity)
    }

    pub(super) fn listed(row: &Value) -> Self {
        Self {
            output_limit: limit(&row["max_output_tokens"])
                .or_else(|| limit(&row["max_completion_tokens"]))
                .or_else(|| limit(&row["top_provider"]["max_completion_tokens"]))
                .or_else(|| limit(&row["limit"]["output"])),
            runtime: limit(&row["meta"]["n_ctx"])
                .or_else(|| limit(&row["n_ctx"]))
                .or_else(|| limit(&row["context_length"])),
            capacity: limit(&row["max_context_length"])
                .or_else(|| limit(&row["max_model_len"]))
                .or_else(|| limit(&row["limit"]["context"]))
                .or_else(|| limit(&row["context_window"])),
            vision: input_flag(
                row,
                &["vision", "images", "supports_vision", "supports_images"],
                &["image", "images", "image_url", "vision"],
            ),
            hearing: input_flag(
                row,
                &["audio", "supports_audio", "supports_audio_input"],
                &["audio", "input_audio", "speech"],
            ),
            video: input_flag(
                row,
                &["video", "supports_video", "supports_video_input"],
                &["video", "video_url", "input_video"],
            ),
        }
    }

    pub(super) fn merge_strata_health(&mut self, health: &Value, model: &str) {
        if health["service"] != "strata" || health["loaded"] != true || health["model"] != model {
            return;
        }
        self.runtime = self.runtime.or_else(|| limit(&health["max_context"]));
        self.vision = self.vision.or_else(|| health["images"].as_bool());
        self.hearing = self.hearing.or_else(|| health["audio"].as_bool());
        self.video = self.video.or_else(|| health["video"].as_bool());
    }

    pub(super) fn ollama(running: Option<&Value>, info: &Value) -> Self {
        let mut report = Self::listed(info);
        let configured = info["parameters"].as_str().and_then(|s| {
            s.lines().find_map(|line| {
                let mut fields = line.split_whitespace();
                if fields.next()? != "num_ctx" {
                    return None;
                }
                let n = fields.next()?.parse::<u32>().ok()?;
                (1..=16_777_216).contains(&n).then_some(n)
            })
        });
        report.runtime =
            running.and_then(|r| limit(&r["context_length"]).or_else(|| limit(&r["num_ctx"])));
        let model_info = &info["model_info"];
        let native = model_info["general.architecture"]
            .as_str()
            .and_then(|arch| limit(&model_info[format!("{arch}.context_length")]));
        report.capacity = configured.or(native).or(report.capacity);
        report
    }
}

pub(super) fn local_names(
    active: &Value,
    tags: Option<&Value>,
    ollama: bool,
) -> Vec<(String, bool)> {
    let mut result = Vec::new();
    for (data, live) in [(Some(active), true), (tags, false)] {
        let Some(rows) = data.and_then(|r| r[if ollama { "models" } else { "data" }].as_array())
        else {
            continue;
        };
        for row in rows {
            if result.len() >= 128 {
                return result;
            }
            let (name, loaded) = if ollama {
                if !row["remote_host"].is_null() || !row["remote_model"].is_null() {
                    continue;
                }
                (row["name"].as_str().or_else(|| row["model"].as_str()), live)
            } else {
                if row["owned_by"] != "strata" {
                    continue;
                }
                (
                    row["id"].as_str(),
                    row["status"]["value"] == "loaded" || row["loaded"] == true,
                )
            };
            let Some(name) = name else {
                continue;
            };
            if name.is_empty()
                || name.len() > 160
                || name.trim() != name
                || name.chars().any(char::is_control)
                || name.starts_with('/')
                || name.contains('\\')
                || name.contains("://")
                || result.iter().any(|(old, _)| old == name)
            {
                continue;
            }
            result.push((name.to_string(), loaded));
        }
    }
    result.sort_by_key(|(_, running)| !running);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reported_inputs_and_live_window_win_over_theoretical_or_output_metadata() {
        let mut data = ModelMetadata::listed(&json!({"id":"example","meta":{"n_ctx":262144},
            "max_model_len":524288,"architecture":{"input_modalities":["text","image"],"output_modalities":["text","audio","video"]}}));
        assert_eq!(data.context(), Some(262144));
        assert_eq!(
            (data.vision, data.hearing, data.video),
            (Some(true), Some(false), Some(false))
        );
        data.merge_strata_health(&json!({"model":"other","service":"strata","loaded":true,"max_context":99,"images":false}),"example");
        assert_eq!(data.context(), Some(262144));
        let mut blank = ModelMetadata::listed(
            &json!({"context_length":0,"max_model_len":999999999,"capabilities":["completion"]}),
        );
        assert_eq!(blank, ModelMetadata::default());
        blank.merge_strata_health(&json!({"model":"example","service":"strata","loaded":true,"max_context":65536,"images":true}),"example");
        assert_eq!(blank.context(), Some(65536));
        assert_eq!(
            (blank.vision, blank.hearing, blank.video),
            (Some(true), None, None)
        );
    }

    #[test]
    fn ollama_reports_runtime_configuration_then_model_limits() {
        let mut info = json!({"capabilities":["completion","vision"],"model_info":{"general.architecture":"demo","demo.context_length":131072},"parameters":"temperature 0.5\nnum_ctx   16384"});
        let active = ModelMetadata::ollama(Some(&json!({"context_length":4096})), &info);
        assert_eq!(active.context(), Some(4096));
        assert_eq!(active.vision, Some(true));
        assert_eq!(ModelMetadata::ollama(None, &info).context(), Some(16384));
        info["parameters"] = Value::Null;
        assert_eq!(ModelMetadata::ollama(None, &info).context(), Some(131072));
    }

    #[test]
    fn picker_keeps_live_models_first_and_does_not_echo_non_names() {
        let ps = json!({"models":[{"name":"active:1"}]});
        let tags = json!({"models":[{"name":"available:2"},{"name":"active:1"},{"model":"remote","remote_host":"example"},{"name":"https://key.invalid/name"}]});
        assert_eq!(
            local_names(&ps, Some(&tags), true),
            vec![("active:1".into(), true), ("available:2".into(), false)]
        );
        let listing = json!({"data":[{"owned_by":"strata","id":"local","status":{"value":"loaded"}},{"owned_by":"other","id":"omit"}]});
        assert_eq!(
            local_names(&listing, None, false),
            vec![("local".into(), true)]
        );
    }

    #[tokio::test]
    async fn inspecting_a_cold_ollama_model_does_not_start_it_or_grant_inference() {
        use crate::{DirectClient, DirectClientConfig, DirectProtocol};
        use axum::{
            body::Bytes,
            http::{HeaderMap, Method, Uri},
            Json, Router,
        };
        use std::sync::{Arc, Mutex};
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let app = Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let seen = seen.clone();
            async move {
                assert!(!headers.contains_key("authorization") && !headers.contains_key("x-api-key"));
                seen.lock().unwrap().push(format!("{method} {uri}"));
                match uri.path() {
                    "/api/ps" => Json(json!({"models":[]})),
                    "/api/show" => {
                        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({"model":"cold"}));
                        Json(json!({"details":{"format":"gguf"},"capabilities":["completion","vision"],
                            "model_info":{"general.parameter_count":42,"general.architecture":"test","test.context_length":32768}}))
                    }
                    _ => panic!("metadata request used an unexpected endpoint"),
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let cfg = DirectClientConfig::new(DirectProtocol::OllamaChat, &base, "").unwrap();
        let client = DirectClient::new(cfg).unwrap();
        let info = client.model_metadata("cold", false, true).await.unwrap();
        assert_eq!(
            (info.runtime, info.capacity, info.vision),
            (None, Some(32768), Some(true))
        );
        assert_eq!(
            client
                .check_ready("cold", false, false, true)
                .await
                .unwrap_err(),
            DirectClient::OLLAMA_NOT_LOADED
        );
        assert_eq!(
            *requests.lock().unwrap(),
            ["GET /api/ps", "POST /api/show", "GET /api/ps"]
        );
        server.abort();
    }
}

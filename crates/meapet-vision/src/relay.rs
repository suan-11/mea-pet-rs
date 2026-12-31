//! Relay vision observation client (dedicated Ollama / MiMo vision model -> bounded JSON).

use meapet_config::VisionConfig;
use meapet_direct::{
    CanonicalChatRequest, CanonicalMessage, ContentPart, DirectClient, DirectClientConfig,
    DirectProtocol, DirectStreamEvent, MessageContent,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::capture::CapturedImage;
use crate::observation::{parse_vision_observation, VisionObservation};
use crate::policy::{effective_relay_endpoint, is_local_endpoint};

const RELAY_SYSTEM_PROMPT: &str = concat!(
    "你是一个克制的屏幕观察摘要器。请只输出一个 JSON 对象，包含以下字段：",
    "summary（不超过800字的客观摘要）、application（当前前台应用名，未知为空串）、",
    "activity（简短活动类别如 coding/browsing/chatting/unknown）、",
    "notable_text（最多10条简短显著文本数组）、sensitive（若画面疑似包含密码/密钥/隐私支付信息则为 true，否则 false）。",
    "严禁抄录密码、密钥、银行卡或完整私人消息。"
);

/// Sends an in-memory [`CapturedImage`] to the configured relay vision model (Ollama / MiMo)
/// and returns a bounded [`VisionObservation`].
pub async fn relay_observe_image(
    vision: &VisionConfig,
    image: &CapturedImage,
    user_hint: &str,
    cancel: CancellationToken,
) -> Result<VisionObservation, String> {
    let backend = vision.backend.trim().to_ascii_lowercase();
    let protocol = match backend.as_str() {
        "ollama" => DirectProtocol::OllamaChat,
        "mimo" => DirectProtocol::OpenaiChat,
        _ => return Err("中转视觉后端未配置（仅支持 ollama 或 mimo）。".to_string()),
    };

    let endpoint = effective_relay_endpoint(vision);
    if endpoint.is_empty() {
        return Err("中转视觉接口地址未配置。".to_string());
    }
    if !is_local_endpoint(&endpoint) && !vision.allow_cloud {
        return Err("未开启允许云端识图（allow_cloud=false），已阻止外发截图。".to_string());
    }
    let model = vision.model.trim();
    if model.is_empty() {
        return Err("中转视觉模型名称未配置。".to_string());
    }

    let api_key = vision.resolved_api_key();
    if protocol != DirectProtocol::OllamaChat && api_key.is_empty() {
        return Err("中转视觉模型缺少 API Key。".to_string());
    }

    let client_cfg =
        DirectClientConfig::new(protocol, &endpoint, api_key).map_err(|e| e.safe_message)?;
    let client = DirectClient::new(client_cfg).map_err(|e| e.safe_message)?;

    let prompt_text = if user_hint.trim().is_empty() {
        "请描述当前屏幕内容并输出规范 JSON 摘要。".to_string()
    } else {
        format!(
            "结合用户关注点「{}」，描述当前屏幕内容并输出规范 JSON 摘要。",
            user_hint.trim()
        )
    };

    let mut req = CanonicalChatRequest::new(
        model.to_string(),
        vec![
            CanonicalMessage::text("system", RELAY_SYSTEM_PROMPT),
            CanonicalMessage {
                role: "user".to_string(),
                content: MessageContent::Parts(vec![
                    ContentPart::Text { text: prompt_text },
                    ContentPart::Image {
                        media_type: image.media_type.clone(),
                        data: image.to_base64(),
                    },
                ]),
            },
        ],
    );
    req.temperature = 0.2;
    req.max_tokens = 600;

    let (tx, mut rx) = mpsc::channel(32);
    let stream_task = tokio::spawn(async move { client.stream_into(&req, cancel, &tx).await });

    let mut acc = String::new();
    while let Some(item) = rx.recv().await {
        match item {
            Ok(DirectStreamEvent::TextDelta(chunk)) => acc.push_str(&chunk),
            Ok(DirectStreamEvent::StreamDone { .. }) => break,
            Ok(_) => {}
            Err(err) => return Err(err.safe_message),
        }
    }

    match stream_task.await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Err(err.safe_message),
        Err(_) => return Err("中转视觉模型任务异常中止。".to_string()),
    }

    parse_vision_observation(&acc).ok_or_else(|| "中转视觉模型未返回可解析的屏幕摘要。".to_string())
}

//! Decode once before accepting a chat. Only the name and raw-byte digest may
//! enter SQLite. Direct and Agent requests share the exact same document.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use encoding_rs::{GBK, UTF_16BE, UTF_16LE};
use meapet_direct::{CanonicalMessage, ContentPart, MessageContent};
use meapet_protocol::{ChatAttachment, FileAttachmentMeta};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// The native editor submits the same untrusted input as the panel. Common
/// validation runs in Attachments::prepare before a turn can be started.
pub fn encode_chat_image(file_name: String, media_type: String, bytes: &[u8]) -> ChatAttachment {
    ChatAttachment {
        file_name,
        media_type,
        base64_data: STANDARD.encode(bytes),
        sha256: None,
    }
}

pub(super) struct Attachments {
    items: Vec<(FileAttachmentMeta, ContentPart)>,
    text_cost: usize,
}

/// Optional provenance, added after routing and compaction so it cannot
/// displace the user's input, force a different model, or enter a summary.
pub(super) fn annotate_visual_context(
    messages: &mut [CanonicalMessage],
    current: bool,
    previous: bool,
    available: usize,
) {
    let hint = if current {
        "\n本轮附有图片。根据能辨认的内容回答所问，区分观察与推断，不猜测不清楚的细节。"
    } else if previous {
        "\n上一轮请求确实附有图片。本轮保留了当时的文字问答，没有重传原图。如用户追问，请依据先前的描述推理，区分历史描述和重新看图。描述不足时再请用户补图。"
    } else {
        return;
    };
    if super::model_router::budget(messages).saturating_add(estimate(hint)) > available {
        return;
    }
    if let Some(system) = messages.first_mut().filter(|m| m.role == "system") {
        if let MessageContent::Text(text) = &mut system.content {
            text.push_str(hint);
        }
    }
}

// Match the original text_budget estimate. It is not a tokenizer or a cost
// estimate for the image input of a multimodal model.
pub(super) fn estimate(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.chars()
        .map(|c| if c.is_ascii() { 1 } else { 6 })
        .sum::<usize>()
        / 4
        + 1
}

fn decode(raw: &[u8]) -> Result<String, String> {
    let invalid = || "文本附件的编码无效，请另存为 UTF-8 后重试。".to_string();
    let decoded = if let Some(rest) = raw.strip_prefix(b"\xef\xbb\xbf") {
        std::str::from_utf8(rest).map_err(|_| invalid())?.into()
    } else if let Some(rest) = raw.strip_prefix(b"\xff\xfe") {
        UTF_16LE
            .decode_without_bom_handling_and_without_replacement(rest)
            .ok_or_else(invalid)?
    } else if let Some(rest) = raw.strip_prefix(b"\xfe\xff") {
        UTF_16BE
            .decode_without_bom_handling_and_without_replacement(rest)
            .ok_or_else(invalid)?
    } else {
        match std::str::from_utf8(raw) {
            Ok(text) => text.into(),
            Err(_) => GBK
                .decode_without_bom_handling_and_without_replacement(raw)
                .ok_or_else(invalid)?,
        }
    };
    if decoded.contains('\0') {
        return Err("文本附件包含二进制数据，请选择纯文本文件。".into());
    }
    Ok(decoded.into_owned())
}

impl Attachments {
    pub fn prepare(input: Vec<ChatAttachment>) -> Result<Self, String> {
        let mut items = Vec::with_capacity(input.len());
        let mut text_cost = 0;
        for att in input {
            let name = att.file_name.trim();
            if name.is_empty()
                || name.chars().count() > 128
                || name.contains(['/', '\\', '<', '>'])
                || name.chars().any(char::is_control)
            {
                return Err("附件名称无效，请使用 128 字以内的文件名。".into());
            }
            let raw = STANDARD
                .decode(att.base64_data.trim())
                .map_err(|_| "附件数据无效，请重新选择文件。")?;
            let meta = FileAttachmentMeta {
                file_name: name.into(),
                sha256: format!("{:x}", Sha256::digest(&raw)),
            };
            let part = if att.media_type.to_ascii_lowercase().starts_with("image/") {
                ContentPart::Image {
                    media_type: att.media_type,
                    data: att.base64_data.trim().into(),
                }
            } else {
                let ext = name
                    .rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .unwrap_or_default();
                if !matches!(
                    ext.as_str(),
                    "txt"
                        | "md"
                        | "csv"
                        | "json"
                        | "log"
                        | "yaml"
                        | "yml"
                        | "xml"
                        | "ini"
                        | "cfg"
                        | "env"
                        | "rs"
                        | "py"
                        | "js"
                        | "ts"
                        | "toml"
                ) {
                    return Err("不支持该附件类型，请选择图片或纯文本文件。".into());
                }
                let text = decode(&raw)?;
                text_cost += estimate(&text) + 50;
                ContentPart::Text {
                    text: format!("\n=== {name} ===\n<<FILE: {name}>>\n{text}\n<<END FILE>>"),
                }
            };
            items.push((meta, part));
        }
        Ok(Self { items, text_cost })
    }

    pub fn has_images(&self) -> bool {
        self.items
            .iter()
            .any(|(_, part)| matches!(part, ContentPart::Image { .. }))
    }

    pub fn has_text(&self) -> bool {
        self.text_cost != 0
    }

    pub fn check_budget(
        &self,
        user: &str,
        history_chars: usize,
        window: usize,
    ) -> Result<(), String> {
        if !self.has_text() {
            return Ok(());
        }
        let budget = (window.saturating_mul(85) / 100).saturating_sub(320);
        let used = history_chars / 2 + estimate(user) + self.text_cost;
        if used > budget {
            return Err(format!("文本附件超出上下文预算（预计 {used}，可用 {budget} tokens）。本次未发送，请缩短文本或移除部分附件。"));
        }
        Ok(())
    }

    pub fn metadata(&self) -> Vec<FileAttachmentMeta> {
        self.items.iter().map(|(meta, _)| meta.clone()).collect()
    }

    pub fn direct(&self, user: &str) -> CanonicalMessage {
        if self.items.is_empty() {
            return CanonicalMessage::text("user", user);
        }
        let mut parts = vec![ContentPart::Text { text: user.into() }];
        parts.extend(self.items.iter().map(|(_, part)| part.clone()));
        CanonicalMessage {
            role: "user".into(),
            content: MessageContent::Parts(parts),
        }
    }

    pub fn agent(&self) -> (String, Vec<Value>) {
        let mut docs = Vec::new();
        let mut images = Vec::new();
        for (meta, part) in &self.items {
            match part {
                ContentPart::Text { text } => docs.push(text.as_str()),
                ContentPart::Image { media_type, data } => images.push(json!({
                    "type":"image", "file_name":meta.file_name, "media_type":media_type, "data":data,
                })),
            }
        }
        (docs.join("\n"), images)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_hint_will_not_crowd_out_the_current_message_or_the_reply() {
        let mut messages = [
            CanonicalMessage::text("system", "规则"),
            CanonicalMessage::text("user", "提问"),
        ];
        let limit = crate::model_router::budget(&messages);
        annotate_visual_context(&mut messages, false, true, limit);
        assert!(matches!(&messages[0].content, MessageContent::Text(text) if text == "规则"));
        annotate_visual_context(&mut messages, true, true, 8192);
        assert!(matches!(&messages[0].content, MessageContent::Text(text)
            if text.contains("本轮附有图片") && !text.contains("上一轮请求")));
        assert!(matches!(&messages[1].content, MessageContent::Text(text) if text == "提问"));
    }

    fn file(name: &str, raw: &[u8]) -> ChatAttachment {
        ChatAttachment {
            file_name: name.into(),
            media_type: "text/plain".into(),
            base64_data: STANDARD.encode(raw),
            sha256: Some("0".repeat(64)),
        }
    }

    #[test]
    fn full_document_reaches_both_routes_but_only_metadata_survives() {
        let content = format!("{}完整结尾", "abc ".repeat(2200));
        let attachments = Attachments::prepare(vec![file("长文.md", content.as_bytes())]).unwrap();
        attachments.check_budget("读完", 0, 8192).unwrap();
        let MessageContent::Parts(parts) = attachments.direct("读完").content else {
            panic!()
        };
        let ContentPart::Text { text } = &parts[1] else {
            panic!()
        };
        let (agent, images) = attachments.agent();
        assert_eq!(text, &agent);
        assert!(agent.contains(&content));
        assert!(agent.ends_with("完整结尾\n<<END FILE>>"));
        assert!(images.is_empty());
        let meta = attachments.metadata();
        assert_eq!(
            meta[0].sha256,
            format!("{:x}", Sha256::digest(content.as_bytes()))
        );
        assert!(!serde_json::to_string(&meta).unwrap().contains("完整结尾"));
    }

    #[test]
    fn bom_and_gbk_are_decoded_without_corrupting_chinese() {
        for raw in [
            &b"\xef\xbb\xbf\xe4\xbd\xa0"[..],
            b"\xff\xfe\x60\x4f",
            b"\xfe\xff\x4f\x60",
            b"\xc4\xe3",
        ] {
            assert_eq!(decode(raw).unwrap(), "你");
        }
        for raw in [&b"\xff\xfe\0"[..], b"\xef\xbb\xbf\x99", b"bad\0input"] {
            assert!(decode(raw).is_err());
        }
    }

    #[test]
    fn budget_includes_history_user_and_every_duplicate_without_truncation() {
        assert_eq!(estimate("abcd甲乙"), 5);
        let docs =
            Attachments::prepare((0..12).map(|_| file("重复.csv", b"abcd")).collect()).unwrap();
        assert_eq!(docs.text_cost, 12 * 52);
        docs.check_budget("甲乙", 0, 8192).unwrap();
        assert!(docs.check_budget("甲乙", 13000, 8192).is_err());
        let big =
            Attachments::prepare(vec![file("长文.txt", "字".repeat(5000).as_bytes())]).unwrap();
        assert!(big.check_budget("", 0, 8192).is_err());
        big.check_budget("", 0, 16384).unwrap();
        for name in ["../a.txt", "a\n.txt", "a.bin", ""] {
            assert!(Attachments::prepare(vec![file(name, b"x")]).is_err());
        }
        let mut invalid = file("a.md", b"hello");
        invalid.base64_data = "!".into();
        assert!(Attachments::prepare(vec![invalid]).is_err());
    }
}

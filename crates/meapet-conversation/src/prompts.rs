//! System prompt and output protocol instructions shared by Direct LLM and Agent Link v1.

use meapet_protocol::FrontendCapabilities;

/// Shared identity for ordinary chat and short, scoped tool responses.
pub fn character_identity(character_name: &str) -> String {
    format!("你是桌面宠物「{character_name}」。")
}

/// Builds the MeaPet segmented output format contract instruction appended to model prompts.
pub fn build_output_protocol_prompt(caps: &FrontendCapabilities, character_name: &str) -> String {
    let moods = if caps.supported_moods.is_empty() {
        "neutral, happy, curious, surprised, annoyed, sad, shy".to_string()
    } else {
        caps.supported_moods.join(", ")
    };

    let identity = character_identity(character_name);
    format!(
        "{identity}请严格使用 MeaPet 分段协议输出回复：\n\
         每段必须包含 <MEAPET_SEGMENT>、<DISPLAY>...</DISPLAY> 与 <META>{{...}}</META>，\n\
         全部结束后输出 <MEAPET_DONE />。\n\
         <META> 必须为单行合法 JSON，包含以下 5 个键：\n\
         - voice_text: 朗读文本（非空，不引入未展示的新事实）\n\
         - voice_language: BCP-47 语言码（如 zh-CN、ja、en）\n\
         - mood: 从 [{moods}] 中选择\n\
         - tts_style: 语气风格提示（允许空字符串 \"\"）\n\
         示例：\n\
         <MEAPET_SEGMENT>\n\
         <DISPLAY>你好呀，今天过得怎么样？</DISPLAY>\n\
         <META>{{\"voice_text\":\"你好呀，今天过得怎么样？\",\"voice_language\":\"zh-CN\",\"mood\":\"happy\",\"tts_style\":\"轻快\"}}</META>\n\
         </MEAPET_SEGMENT>\n\
         <MEAPET_DONE />"
    )
}

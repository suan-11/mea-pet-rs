//! The settings page edits a small set of typed paths. It never deserializes
//! and rewrites whole subtrees, which could drop unknown or plugin settings.
use crate::ui::Ui;
use serde_json::{json, Value};

pub(super) type Choices = &'static [(&'static str, &'static str)];

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Check,
    Text,
    Secret,
    Select(Choices),
    Number(u64, u64),
    Scale(f64, f64),
    Ids,
}
use Kind::*;

#[derive(Clone, Copy)]
pub(super) struct Field(pub &'static str, pub &'static str, pub Kind);

pub(super) fn text<'a>(cfg: &'a Value, path: &str) -> &'a str {
    cfg.pointer(path).and_then(Value::as_str).unwrap_or("")
}
pub(super) fn yes(cfg: &Value, path: &str) -> bool {
    cfg.pointer(path).and_then(Value::as_bool).unwrap_or(false)
}

impl Field {
    pub fn key(self) -> String {
        format!("set{}", self.0.replace('/', "_"))
    }

    pub fn current(self, cfg: &Value) -> String {
        let Some(v) = cfg.pointer(self.0) else {
            return String::new();
        };
        match v {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_i64)
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join("，"),
            _ => v.to_string(),
        }
    }

    pub fn parse(self, input: &str) -> Result<Value, String> {
        let raw = input.trim();
        let label = self.1;
        let range = |lo: String, hi: String| format!("请把「{label}」设在 {lo} 到 {hi} 之间。");
        Ok(match self.2 {
            Check => json!(input == "true"),
            Text => json!(raw),
            Secret => json!(raw),
            Select(items) if items.iter().any(|&(id, _)| id == raw) => json!(raw),
            Select(_) => return Err(format!("请重新选择「{label}」。")),
            Number(lo, hi) => json!(raw
                .parse::<u64>()
                .ok()
                .filter(|x| (lo..=hi).contains(x))
                .ok_or_else(|| range(lo.to_string(), hi.to_string()))?),
            Scale(lo, hi) => json!(raw
                .parse::<f64>()
                .ok()
                .filter(|x| (lo..=hi).contains(x))
                .ok_or_else(|| range(lo.to_string(), hi.to_string()))?),
            Ids => {
                let mut ids = Vec::new();
                for id in raw
                    .split(|ch: char| ch == '，' || ch == ',' || ch.is_whitespace())
                    .filter(|id| !id.is_empty())
                {
                    let id = id
                        .parse::<i64>()
                        .ok()
                        .filter(|id| *id > 0)
                        .ok_or_else(|| format!("「{label}」请填数字，多个号码用逗号隔开。"))?;
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                json!(ids)
            }
        })
    }

    pub fn render(self, ui: &mut Ui, value: &str) {
        let key = &self.key();
        match self.2 {
            Check => ui.check(key, self.1, value == "true"),
            Select(items) => {
                if items.iter().any(|&(v, _)| v == value) {
                    ui.select(key, self.1, value, items);
                } else {
                    // Preserve settings from older or optional engines.
                    let mut options = items.to_vec();
                    options.push((value, "沿用现有选项"));
                    ui.select(key, self.1, value, &options);
                }
            }
            Secret => ui.password(key, self.1, value),
            _ => ui.input(key, self.1, value),
        }
    }

    pub fn active(self, cfg: &Value) -> bool {
        let p = self.0;
        if p.starts_with("/llm/agent/") {
            return text(cfg, "/llm/mode") == "agent";
        }
        if p.starts_with("/llm/direct/") {
            return text(cfg, "/llm/mode") == "direct";
        }
        if p.starts_with("/agent_control/") && p != "/agent_control/enabled" {
            return yes(cfg, "/agent_control/enabled");
        }
        if p.starts_with("/onebot/") && p != "/onebot/enabled" {
            if !yes(cfg, "/onebot/enabled") {
                return false;
            }
            for branch in ["forward_ws", "reverse_ws", "http_api", "http_post", "hub"] {
                let prefix = format!("/onebot/{branch}/");
                if p.starts_with(&prefix) && !p.ends_with("/enabled") {
                    return yes(cfg, &format!("{prefix}enabled"));
                }
            }
        }
        if p.starts_with("/tts/") && p != "/tts/enabled" {
            if !yes(cfg, "/tts/enabled") {
                return false;
            }
            let engine = text(cfg, "/tts/engine");
            if p.starts_with("/tts/gsv_") {
                return engine == "gpt_sovits";
            }
            if p.starts_with("/tts/onnx_") {
                return engine == "sherpa_onnx";
            }
            if p.starts_with("/tts/vits_") {
                return engine == "vits_onnx";
            }
            if matches!(
                p,
                "/tts/api_base" | "/tts/api_key" | "/tts/model" | "/tts/voice"
            ) {
                return engine == "mimo";
            }
        }
        if p.starts_with("/voice_input/") && p != "/voice_input/enabled" {
            if !yes(cfg, "/voice_input/enabled") {
                return false;
            }
            let cloud = text(cfg, "/voice_input/asr/provider") == "openai_compatible";
            if p.starts_with("/voice_input/asr/") && !p.ends_with("/provider") {
                return if p.ends_with("/model_dir") || p.ends_with("/precision") {
                    !cloud
                } else {
                    cloud
                };
            }
            if p.starts_with("/voice_input/wake_word/") && !p.ends_with("/enabled") {
                return yes(cfg, "/voice_input/wake_word/enabled");
            }
        }
        if p.starts_with("/memory/") && p != "/memory/enabled" {
            if !yes(cfg, "/memory/enabled") {
                return false;
            }
            if p.starts_with("/memory/sleep_consolidation/")
                && p != "/memory/sleep_consolidation/enabled"
            {
                if !yes(cfg, "/memory/sleep_consolidation/enabled") {
                    return false;
                }
                if p.contains("/model_override/") && !p.ends_with("/enabled") {
                    return yes(cfg, "/memory/sleep_consolidation/model_override/enabled");
                }
            }
            if p.starts_with("/memory/embedding/") && !p.ends_with("/enabled") {
                return yes(cfg, "/memory/embedding/enabled");
            }
        }
        if p.starts_with("/vision/") && p != "/vision/enabled" {
            if !yes(cfg, "/vision/enabled") {
                return false;
            }
            return match p {
                "/vision/backend" | "/vision/model" | "/vision/api_key" | "/vision/api_base" => {
                    text(cfg, "/vision/mode") == "relay"
                }
                "/vision/main_model_supports_images" => text(cfg, "/vision/mode") == "inherit",
                _ => true,
            };
        }
        if p.starts_with("/watcher/") {
            return (yes(cfg, "/vision/enabled") || yes(cfg, "/watcher/enabled"))
                && (p.ends_with("/enabled") || yes(cfg, "/watcher/enabled"));
        }
        true
    }
}

const PROTOCOLS: Choices = &[
    ("openai_chat", "OpenAI 兼容"),
    ("ollama_chat", "Ollama"),
    ("anthropic_messages", "Anthropic"),
    ("openai_responses", "OpenAI Responses"),
];

pub(super) struct Group {
    pub key: &'static str,
    pub title: &'static str,
    pub common: &'static [Field],
    pub advanced: &'static [Field],
}

pub(super) const VECTOR: &[Field] = &[
    Field("/memory/embedding/enabled", "启用语义检索", Check),
    Field(
        "/memory/embedding/protocol",
        "向量服务类型",
        Select(&[("openai", "OpenAI 兼容"), ("ollama", "Ollama")]),
    ),
    Field("/memory/embedding/model", "向量模型", Text),
    Field("/memory/embedding/api_base", "向量服务地址", Text),
    Field("/memory/embedding/api_key", "向量服务密钥", Secret),
];

pub(super) const GROUPS: &[Group] = &[
    Group {
        key: "models",
        title: "模型与费用",
        common: &[
            Field(
                "/llm/mode",
                "谁来回复消息",
                Select(&[("direct", "使用我的模型"), ("agent", "外部智能体")]),
            ),
            Field(
                super::MODEL_WAIT,
                "模型回复最长等待时间（秒）",
                Number(1, meapet_config::MODEL_REPLY_MAX_SECONDS),
            ),
        ],
        advanced: &[
            Field(
                "/llm/direct/max_tokens",
                "单次回复上限（tokens）",
                Number(1, meapet_config::MODEL_REPLY_MAX_TOKENS as u64),
            ),
            Field("/llm/direct/temperature", "回答的随机程度", Scale(0., 2.)),
            Field(
                "/llm/agent/kind",
                "智能体类型",
                Select(&[
                    ("agent_link", "Agent Link"),
                    ("hermes", "Hermes"),
                    ("openclaw", "OpenClaw"),
                ]),
            ),
            Field("/llm/agent/base_url", "智能体服务地址", Text),
            Field("/llm/agent/auth_token", "连接令牌", Secret),
            Field("/llm/agent/model", "指定的模型（可留空）", Text),
            Field(
                "/llm/agent/timeout_seconds",
                "等待时间（秒）",
                Number(1, 86400),
            ),
        ],
    },
    Group {
        key: "tools",
        title: "工具与权限",
        common: &[Field(
            "/agent_control/enabled",
            "允许其他智能体通过 MCP 控制 Mea",
            Check,
        )],
        advanced: &[
            Field("/agent_control/listen_host", "允许连接的本机地址", Text),
            Field("/agent_control/port", "服务端口", Number(1, 65535)),
            Field("/agent_control/allowed_agent_ip", "允许的智能体 IP", Text),
            Field("/agent_control/cert_file", "服务器证书文件", Text),
            Field("/agent_control/key_file", "服务器私钥文件", Text),
            Field("/agent_control/ca_file", "信任的证书文件", Text),
        ],
    },
    Group {
        key: "pet",
        title: "外观与互动",
        common: &[
            Field(
                "/display/size_factor",
                "桌宠大小（0.3 到 3 倍）",
                Scale(0.3, 3.),
            ),
            Field("/click_feedback/enabled", "点击桌宠时回应", Check),
            Field("/display/reduced_motion", "减少动态效果", Check),
        ],
        advanced: &[
            Field("/display/fps", "最大帧率", Number(15, 120)),
            Field(
                "/audio/sfx_volume_percent",
                "互动音效音量（0 到 100）",
                Number(0, 100),
            ),
            Field(
                "/click_feedback/cooldown_ms",
                "两次点击回应之间的间隔（毫秒）",
                Number(0, 600000),
            ),
        ],
    },
    Group {
        key: "audio",
        title: "语音与听写",
        common: &[
            Field("/tts/enabled", "朗读 Mea 的回复", Check),
            Field(
                "/tts/engine",
                "朗读方式",
                Select(&[
                    ("disabled", "仅显示气泡"),
                    ("gpt_sovits", "GPT-SoVITS · 本机"),
                    ("vits_onnx", "VITS · 本机"),
                    ("sherpa_onnx", "Sherpa ONNX · 本机"),
                    ("mimo", "MiMo · 云端"),
                ]),
            ),
            Field(
                "/audio/tts_volume_percent",
                "朗读音量（0 到 100）",
                Number(0, 100),
            ),
            Field("/voice_input/enabled", "启用麦克风听写", Check),
            Field(
                "/voice_input/mode",
                "听写方式",
                Select(&[
                    ("toggle", "点按开始或结束"),
                    ("hands_free", "持续监听，自动断句"),
                ]),
            ),
            Field("/voice_input/auto_send", "识别完直接发送", Check),
        ],
        advanced: &[
            Field(
                "/tts/voice_lang",
                "朗读语言",
                Select(&[("zh-CN", "中文"), ("ja", "日语"), ("en", "英语")]),
            ),
            Field("/tts/gsv_root", "GPT-SoVITS 模型目录", Text),
            Field("/tts/gsv_ref_wav", "参考音频文件", Text),
            Field("/tts/gsv_speed", "语速", Scale(0.5, 2.)),
            Field("/tts/vits_model_dir", "VITS 模型目录", Text),
            Field("/tts/onnx_model_dir", "ONNX 模型目录", Text),
            Field("/tts/onnx_speed", "朗读速度", Scale(0.1, 5.)),
            Field("/tts/api_base", "云端朗读地址", Text),
            Field("/tts/api_key", "云端朗读密钥", Secret),
            Field("/tts/model", "语音模型", Text),
            Field("/tts/voice", "声音", Text),
            Field("/voice_input/ptt_hotkey", "听写快捷键", Text),
            Field(
                "/voice_input/language",
                "听写语言",
                Select(&[
                    ("zh", "中文"),
                    ("auto", "自动判断"),
                    ("en", "英语"),
                    ("ja", "日语"),
                ]),
            ),
            Field(
                "/voice_input/asr/provider",
                "识别方式",
                Select(&[
                    ("sherpa_onnx", "Sherpa ONNX · 本机"),
                    ("openai_compatible", "OpenAI 兼容服务"),
                ]),
            ),
            Field("/voice_input/asr/model_dir", "本机听写模型目录", Text),
            Field(
                "/voice_input/asr/precision",
                "识别精度",
                Select(&[("int8", "INT8"), ("fp32", "FP32")]),
            ),
            Field("/voice_input/asr/api_base", "听写服务地址", Text),
            Field("/voice_input/asr/api_key", "听写服务密钥", Secret),
            Field("/voice_input/asr/model", "听写模型", Text),
            Field("/voice_input/wake_word/enabled", "使用唤醒词", Check),
            Field("/voice_input/wake_word/model_dir", "唤醒模型目录", Text),
            Field("/voice_input/wake_word/keywords_file", "唤醒词文件", Text),
        ],
    },
    Group {
        key: "privacy",
        title: "视觉与记忆",
        common: &[
            Field("/memory/enabled", "允许记住对话内容", Check),
            Field(
                "/memory/sleep_consolidation/enabled",
                "空闲时整理记忆",
                Check,
            ),
            Field("/vision/enabled", "允许屏幕识图", Check),
            Field(
                "/vision/mode",
                "屏幕识图方式",
                Select(&[
                    ("disabled", "暂停识图"),
                    ("inherit", "使用主模型"),
                    ("relay", "单独识图服务"),
                ]),
            ),
            Field("/watcher/enabled", "空闲时主动查看屏幕", Check),
        ],
        advanced: &[
            Field(
                "/memory/retrieval/recent_turns",
                "随对话带入的最近轮数",
                Number(0, 1000),
            ),
            Field(
                "/memory/sleep_consolidation/idle_minutes",
                "空闲多久后开始整理（分钟）",
                Number(1, 10080),
            ),
            Field(
                "/memory/sleep_consolidation/model_override/enabled",
                "指定专用的记忆整理模型",
                Check,
            ),
            Field(
                "/memory/sleep_consolidation/model_override/protocol",
                "整理服务类型",
                Select(PROTOCOLS),
            ),
            Field(
                "/memory/sleep_consolidation/model_override/model",
                "整理模型",
                Text,
            ),
            Field(
                "/memory/sleep_consolidation/model_override/api_base",
                "整理服务地址",
                Text,
            ),
            Field(
                "/memory/sleep_consolidation/model_override/api_key",
                "整理服务密钥",
                Secret,
            ),
            Field(
                "/vision/default_scope",
                "识图范围",
                Select(&[
                    ("region", "框选区域"),
                    ("application", "指定应用窗口"),
                    ("full_screen", "整个屏幕"),
                ]),
            ),
            Field(
                "/vision/allow_cloud",
                "允许把屏幕截屏发往云端（仅影响屏幕识图与看屏）",
                Check,
            ),
            Field(
                "/vision/main_model_supports_images",
                "主模型已支持图片输入",
                Check,
            ),
            Field(
                "/vision/backend",
                "独立识图方式",
                Select(&[("ollama", "本机 Ollama"), ("mimo", "MiMo 云端")]),
            ),
            Field("/vision/model", "屏幕识图模型", Text),
            Field("/vision/api_base", "屏幕识图地址", Text),
            Field("/vision/api_key", "识图服务密钥", Secret),
            Field("/watcher/idle_only", "仅在空闲时查看屏幕", Check),
        ],
    },
    Group {
        key: "messages",
        title: "消息接入",
        common: &[
            Field("/onebot/enabled", "启用 OneBot", Check),
            Field(
                "/onebot/reply_mode",
                "接收后怎么处理",
                Select(&[
                    ("pet", "桌宠回复"),
                    ("hub", "仅转发"),
                    ("both", "回复并转发"),
                ]),
            ),
            Field("/onebot/allow/private", "允许私聊", Check),
            Field("/onebot/allow/groups", "允许群聊", Check),
            Field("/onebot/allow/require_at", "群聊仅在被提及时回复", Check),
            Field("/onebot/forward_ws/enabled", "连接 WebSocket 服务", Check),
            Field("/onebot/forward_ws/url", "WebSocket 地址", Text),
            Field("/onebot/forward_ws/access_token", "连接令牌", Secret),
        ],
        advanced: &[
            Field("/onebot/self_ids", "机器人账号", Ids),
            Field("/onebot/allow/users", "允许的用户号码", Ids),
            Field("/onebot/allow/group_ids", "允许的群号", Ids),
            Field(
                "/onebot/reverse_ws/enabled",
                "接收反向 WebSocket 连接",
                Check,
            ),
            Field("/onebot/reverse_ws/host", "监听地址", Text),
            Field("/onebot/reverse_ws/port", "监听端口", Number(1, 65535)),
            Field("/onebot/reverse_ws/path", "连接路径", Text),
            Field("/onebot/reverse_ws/access_token", "反向连接令牌", Secret),
            Field("/onebot/http_api/enabled", "通过 HTTP 发送消息", Check),
            Field("/onebot/http_api/api_base", "消息服务地址", Text),
            Field("/onebot/http_api/access_token", "消息服务令牌", Secret),
            Field("/onebot/http_post/enabled", "接收 HTTP 推送", Check),
            Field("/onebot/http_post/host", "接收地址", Text),
            Field("/onebot/http_post/port", "接收端口", Number(1, 65535)),
            Field("/onebot/http_post/path", "接收路径", Text),
            Field("/onebot/http_post/access_token", "接收令牌", Secret),
            Field("/onebot/hub/enabled", "启用消息中转", Check),
            Field("/onebot/hub/host", "中转监听地址", Text),
            Field("/onebot/hub/port", "中转端口", Number(1, 65535)),
            Field("/onebot/hub/access_token", "中转服务令牌", Secret),
            Field("/onebot/hub/publish_events", "允许中转事件", Check),
            Field("/onebot/hub/allow_send", "允许中转服务发送消息", Check),
        ],
    },
    Group {
        key: "checks",
        title: "检测与更新",
        common: &[],
        advanced: &[Field(
            "/update/include_prerelease",
            "检查更新时包含预览版本",
            Check,
        )],
    },
];

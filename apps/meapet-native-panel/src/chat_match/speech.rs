//! Conversational replies to a visible MCP question are equivalent to editing
//! the existing fields. The host still commits only the exact reviewed scope.
use super::*;
use crate::spoken;

fn private_field(name: &str) -> bool {
    let key = name.to_ascii_lowercase();
    [
        "password",
        "token",
        "secret",
        "api_key",
        "apikey",
        "credential",
        "authorization",
        "密钥",
        "密码",
        "令牌",
    ]
    .iter()
    .any(|k| key.contains(k))
}

impl Match {
    pub(super) fn return_input(&self, cx: &mut Ctx) {
        if self.held_input && cx.get("composer").is_empty() {
            cx.set("composer", &self.text);
        }
    }

    fn missing(&self, cx: &Ctx) -> Option<(usize, &str, &Value)> {
        let i = self.selected?;
        let item = self.current()?;
        let required = item["schema"]["required"].as_array()?;
        item["schema"]["properties"]
            .as_object()?
            .iter()
            .enumerate()
            .find(|(idx, (name, _))| {
                required.iter().any(|k| k == name.as_str())
                    && cx.get(&field_key(i, *idx)).trim().is_empty()
            })
            .map(|(idx, (name, spec))| (idx, name.as_str(), spec))
    }
    pub(super) fn update_question(&mut self, cx: &mut Ctx) {
        let question = if self.selected.is_none() {
            Some("想用哪一个？告诉我名字或第几个就好。".to_owned())
        } else {
            self.missing(cx).map(|(_, field, _)| match field {
                "city" => "想查哪个城市？".into(),
                "location" => "想查哪里？".into(),
                "query" => "想查什么？".into(),
                "text" | "message" => "要处理哪段文字？".into(),
                "code" => "想检查哪段代码？".into(),
                "limit" => "你想看几条？".into(),
                "expression" => "要算什么？".into(),
                "target_language" => "想翻译成哪种语言？".into(),
                "language" => "用哪种语言？".into(),
                "url" => "是哪个链接？".into(),
                name if private_field(name) => {
                    "这个服务需要凭据，请在服务端配置，不要在聊天里填写。".into()
                }
                _ => format!("还缺「{}」，你想用什么值？", short(field, 40)),
            })
        };
        if question != self.follow_up {
            self.follow_up = question;
            cx.redraw();
        }
    }

    #[allow(dead_code)]
    pub(in crate::chat_match) fn choose_by_name(&self, text: &str) -> Option<usize> {
        let item = |field: &str| {
            spoken::choice(
                text,
                self.choices.iter().map(|v| v[field].as_str().unwrap_or("")),
            )
        };
        let service = item("service_name");
        let tool = item("tool");
        if service.is_some() && tool.is_some() && tool != service {
            return None;
        }
        service.or(tool)
    }

    // Called only by the composer's own Send event, never by a tool response.
    #[allow(dead_code)]
    pub(crate) fn spoken_reply(&mut self, cx: &mut Ctx) {
        if !self.needs_review() || self.hidden || self.pending.is_some() {
            return;
        }
        let raw = cx.get("composer");
        let text = raw.trim();
        if text.is_empty() || self.is_original(text) {
            return;
        }
        if spoken::cancelled(text) {
            cx.set("composer", "");
            self.cancel(cx);
            return;
        }
        if matches!(
            spoken::short_reply(text),
            "同意"
                | "允许这次"
                | "允许"
                | "发送"
                | "可以发"
                | "发"
                | "发出去"
                | "就这么发"
                | "就这样发"
                | "执行"
                | "开始执行"
                | "直接执行"
                | "就用这个"
                | "用这个"
                | "提交"
                | "发给它"
        ) {
            if self.selected.is_some() && self.missing(cx).is_none() {
                cx.set("composer", "");
                self.approve(cx);
            } else {
                cx.status(
                    self.follow_up
                        .as_deref()
                        .unwrap_or("还缺一些信息，暂时没有发送。"),
                );
            }
            return;
        }
        if self.selected.is_none() || (self.choices.len() > 1 && self.missing(cx).is_none()) {
            if let Some(i) = self.choose_by_name(text) {
                self.selected = Some(i);
                cx.set(TARGET, &i.to_string());
                self.seed(cx);
                self.warning = None;
                self.update_question(cx);
                cx.set("composer", "");
                cx.bottom();
                return;
            }
            if self.selected.is_none() {
                cx.status("还没选中工具。告诉我服务的名字或第几个就好。");
                return;
            }
        }
        let Some(i) = self.selected else { return };
        let correction = spoken::correction(text);
        let field = self.missing(cx).or_else(|| {
            let fields = self.current()?["schema"]["properties"].as_object()?;
            if fields.len() != 1 || correction == text {
                return None;
            }
            let (name, spec) = fields.iter().next()?;
            Some((0, name.as_str(), spec))
        });
        let Some((idx, name, spec)) = field else {
            cx.status("材料还留在这里。可以说“发吧”、告诉我要改成什么，或者说“算了”。");
            return;
        };
        if private_field(name) {
            cx.status("请在服务端配置凭据，不要把它发到聊天里。");
            return;
        }
        let value = if let Some(options) = options(spec) {
            let labels: Vec<_> = options.iter().map(display).collect();
            let idx = if spec["type"] == "boolean" {
                let raw = match spoken::short_reply(correction) {
                    "是" | "开启" | "打开" | "要" | "开" => "true",
                    "否" | "关闭" | "不要" | "关" => "false",
                    other => other,
                };
                labels.iter().position(|s| s == raw)
            } else {
                labels
                    .iter()
                    .position(|s| s == correction)
                    .or_else(|| spoken::choice(correction, labels.iter().map(String::as_str)))
            };
            let Some(idx) = idx else {
                cx.status("这项没有匹配的选项，内容已保留。");
                return;
            };
            idx.to_string()
        } else if matches!(
            name,
            "city" | "location" | "limit" | "language" | "target_language"
        ) {
            let s = spoken::short_reply(correction);
            let v = [
                "帮我查一下",
                "查一下",
                "就查",
                "查查",
                "就用",
                "用",
                "查",
                "就看",
                "看",
                "翻译成",
                "译成",
                "在",
            ]
            .into_iter()
            .find_map(|prefix| s.strip_prefix(prefix))
            .unwrap_or(s)
            .trim();
            let v = if name == "limit" {
                v.trim_end_matches(['条', '个'])
            } else {
                v
            };
            if v.is_empty()
                || v.contains(['?', '？', '\n'])
                || ["不用", "先别", "别", "不要", "为什么", "怎么", "换个话题"]
                    .iter()
                    .any(|p| v.starts_with(p))
            {
                cx.status("这次还没有发送。");
                return;
            }
            v.to_owned()
        } else {
            correction.to_owned()
        };
        if value.is_empty() {
            return;
        }
        cx.set(&field_key(i, idx), &value);
        cx.set("composer", "");
        self.warning = None;
        self.update_question(cx);
        cx.bottom();
    }
}

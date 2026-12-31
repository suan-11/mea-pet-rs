//! Local preflight for the authenticated panel. No tools or models are
//! started here. The only outgoing capability is a one-use host-sealed preview.
use super::{
    mcp_client::{Client, Tool},
    AppRuntime, Choice, MemoryScope,
};
use serde_json::{json, Value};

fn has(q: &str, terms: &[&str]) -> bool {
    terms.iter().any(|s| q.contains(s))
}
fn command(q: &str) -> bool {
    if [
        "别",
        "不必",
        "先别",
        "请别",
        "不要",
        "能否介绍",
        "请介绍",
        "请解释",
    ]
    .iter()
    .any(|s| q.starts_with(s))
        || has(
            q,
            &[
                "别帮我",
                "不用你",
                "能不能查天气",
                "你能查哪些",
                "你能查什么",
                "你能查天气吗",
                "你能查询天气吗",
                "你会查",
                "支持查询",
                "可以查天气吗",
                "可以查询天气吗",
                "能查询天气吗",
                "能查天气吗",
                "能看天气吗",
                "是否支持",
                "能否使用",
                "有这个功能",
                "有什么功能",
                "教我",
                "怎么查",
                "查询天气的工具",
                "举个例",
                "这句话",
                "这里写着",
                "示例",
                "他说",
                "她说",
                "只是问",
                "只问",
                "改成",
                "不对，",
                "不是让",
                "别发",
                "不使用",
                "不能用",
                "不要用",
                "先等等",
                "别联网",
                "can you explain",
                "do you support",
                "what can you",
                "how do i",
            ],
        )
        || (has(q, &["“", "「", "‘", "\"", "`"]) && !has(q, &["回显", "翻译成", "搜索"]))
    {
        return false;
    }
    !q.starts_with(['/', '「', '“', '>', '{', '[', '"', '\u{60}', '#'])
        && !has(
            q,
            &[
                "不要",
                "别用",
                "别找",
                "别调",
                "不需要",
                "不想",
                "不用",
                "不必",
                "不允许",
                "不找",
                "不发",
                "无需",
                "禁止",
                "先不",
                "请勿",
                "没让",
                "取消",
                "算了",
                "只聊天",
                "只想",
                "比如",
                "例如",
                "引用",
                "假如",
                "如果",
                "他说",
                "翻译这句话",
                "有什么用",
                "怎么用",
                "如何使用",
                "是什么",
                "支持吗",
                "能做什么",
                "don’t",
                "don't",
                "do not",
                "never ",
                "without ",
            ],
        )
        && (has(
            q,
            &[
                "帮我",
                "查询",
                "查下",
                "查一下",
                "查一查",
                "查查",
                "看看",
                "请",
                "麻烦",
                "找一下",
                "搜一下",
                "搜索",
                "用",
                "调用",
                "让",
                "委托",
                "想知道",
                "获取",
                "几度",
                "天气怎么样",
                "天气如何",
                "天气怎样",
                "几点了",
                "告诉我",
                "计算",
                "回显",
                "翻译成",
                "给我",
                "帮忙",
                "what's",
                "what is ",
                "show me ",
                "can you ",
                "please ",
                "check ",
                "look up ",
                "use ",
            ],
        ) || q.starts_with(['查', '搜', '算'])
            || q.starts_with("列出"))
}

#[derive(Clone, Copy, PartialEq)]
enum Domain {
    Weather,
    Clock,
    Echo,
    Translate,
    Search,
    Review,
    Calculate,
}

fn domain(q: &str) -> Option<Domain> {
    use Domain::*;
    [
        (
            Weather,
            &["天气", "气温", "温度", "weather", "forecast", "temperature"] as &[&str],
        ),
        (
            Clock,
            &[
                "现在几点",
                "几点了",
                "现在的时间",
                "当地时间",
                "当前时间",
                "本地时间",
                "current_time",
                "local_time",
                "get_time",
                "clock",
                "time now",
            ],
        ),
        (Echo, &["回显", "原样返回", "echo"]),
        (Translate, &["翻译", "translate", "translation"]),
        (
            Search,
            &["搜索", "搜一下", "查找", "检索", "search", "lookup"],
        ),
        (
            Review,
            &[
                "检查代码",
                "检查这段代码",
                "看看这段代码",
                "代码审查",
                "代码审阅",
                "review_code",
                "code_review",
                "review the code",
                "lint_code",
            ],
        ),
        (
            Calculate,
            &[
                "计算",
                "算一下",
                "算一算",
                "calculate",
                "calculator",
                "evaluate_math",
            ],
        ),
    ]
    .into_iter()
    .find_map(|(kind, keys)| has(q, keys).then_some(kind))
}
fn score(tool: &Tool, head: &str, scope: Option<Domain>) -> u8 {
    let name = tool.name.to_ascii_lowercase();
    let name_boundary = |c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-';
    if head.split(name_boundary).any(|w| w == name) {
        return 10;
    }
    let d = tool.description.to_ascii_lowercase();
    if scope.is_some() && domain(&name) == scope {
        return 6;
    }
    if scope.is_some() && domain(&d) == scope {
        return 4;
    }
    // Descriptions are untrusted data. Only exact, nontrivial labels count.
    let d = d.trim().trim_end_matches('。');
    if (4..=32).contains(&d.chars().count())
        && head.contains(d)
        && (scope.is_some()
            || ["调用", "使用", "用", "让"]
                .iter()
                .any(|verb| head.contains(&format!("{verb}{d}"))))
    {
        return 3;
    }
    0
}

fn city(text: &str) -> Option<&str> {
    let start = ["天气", "气温", "温度", "现在几点", "当地时间"]
        .iter()
        .filter_map(|t| text.find(t))
        .min()?;
    let mut left = text[..start].trim();
    for introducer in [
        "你能",
        "能不能",
        "麻烦",
        "请帮我",
        "帮我",
        "调用",
        "用",
        "查一下",
        "查查",
        "看看",
        "查下",
        "查询",
        "查一查",
        "查",
        "告诉我",
        "获取",
        "请问",
        "请",
        "我想知道",
        "关于",
        "的城市是",
    ] {
        if let Some((_, v)) = left.rsplit_once(introducer) {
            left = v.trim();
        }
    }
    for term in [
        "的", "今天", "明天", "今日", "明日", "现在", "当前", "本地", "一下", "的",
    ] {
        left = left.trim_start_matches(term).trim_end_matches(term).trim();
    }
    if left.is_empty()
        || left.chars().count() > 18
        || left.chars().any(|c| !c.is_alphabetic() && c != ' ')
    {
        None
    } else {
        Some(left)
    }
}

fn extract(tool: &Tool, head: &str, material: &str) -> Value {
    let mut args = json!({});
    let Some(fields) = tool.input_schema["properties"].as_object() else {
        return args;
    };
    let raw = head.trim_end_matches(['!', '！', '。', '？', '?']);
    for (name, spec) in fields {
        let field = name.to_ascii_lowercase();
        let hint = spec
            .get("description")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let value = if matches!(field.as_str(), "city" | "city_name" | "location" | "place")
            || hint.contains("城市")
        {
            city(raw).or_else(|| (!material.is_empty() && material.len() <= 64).then_some(material))
        } else if matches!(
            field.as_str(),
            "target" | "lang" | "language" | "target_lang" | "target_language"
        ) {
            [
                ("英语", "en"),
                ("英文", "en"),
                ("中文", "zh"),
                ("日语", "ja"),
                ("日文", "ja"),
            ]
            .into_iter()
            .find_map(|(label, key)| raw.contains(label).then_some(key))
        } else if !material.is_empty()
            && (fields.len() == 1
                || matches!(
                    field.as_str(),
                    "text"
                        | "query"
                        | "message"
                        | "input"
                        | "content"
                        | "code"
                        | "expression"
                        | "source"
                ))
        {
            Some(material)
        } else if matches!(
            field.as_str(),
            "text"
                | "query"
                | "message"
                | "input"
                | "content"
                | "expression"
                | "keyword"
                | "keywords"
                | "q"
        ) {
            [
                "回显",
                "原样返回",
                "搜索",
                "检索",
                "搜一下",
                "计算",
                "算一下",
                "echo ",
                "search ",
            ]
            .iter()
            .find_map(|kw| raw.split_once(kw).map(|(_, tail)| tail.trim()))
            .filter(|v| !v.is_empty())
        } else {
            None
        };
        if let Some(s) = value {
            let v = match spec["type"].as_str() {
                Some("string") => json!(s),
                Some("number" | "integer" | "boolean") => match serde_json::from_str::<Value>(s) {
                    Ok(n) if n.is_number() || n.is_boolean() => n,
                    _ => continue,
                },
                _ => continue,
            };
            args[name] = v;
        }
    }
    args
}

fn split_material(text: &str) -> (&str, &str) {
    for (index, sep) in text.match_indices(['\n', '：', ':']) {
        let (head, rest) = text.split_at(index);
        let body = &rest[sep.len()..];
        if sep == ":"
            && (head.ends_with(':')
                || body.starts_with(['/', '\\', ':'])
                || head
                    .rsplit(char::is_whitespace)
                    .next()
                    .is_some_and(|word| word.contains("://")))
        {
            continue;
        }
        return (head.trim(), body.trim());
    }
    (text.trim(), "")
}

fn match_services(text: &str, services: &Value, tools: Vec<Tool>, reserved: bool) -> Value {
    let none = json!({"kind":"none"});
    let (head, body) = split_material(text);
    let q = head.to_ascii_lowercase();
    if !command(&q) || q.len() > 1600 {
        return none;
    }
    let entries = services["services"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut names = entries
        .iter()
        .filter_map(|s| {
            let label = s["name"].as_str()?.to_ascii_lowercase();
            if label.is_empty() || !q.contains(&label) {
                return None;
            }
            let (before, after) = q.split_once(&label)?;
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            if (label.ends_with(word) && after.starts_with(word))
                || (label.starts_with(word) && before.ends_with(word))
            {
                return None;
            }
            let before = before.trim_end();
            if !(before.is_empty()
                || [
                    "调用",
                    "使用",
                    "请用",
                    "帮我用",
                    "用",
                    "让",
                    "交给",
                    "找",
                    "通过",
                    "问问",
                    "请",
                    "use",
                    "ask",
                ]
                .iter()
                .any(|p| before.ends_with(p)))
            {
                return None;
            }
            Some((label, s))
        })
        .collect::<Vec<_>>();
    names.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    if let Some((long, _)) = names.first() {
        let long = long.clone();
        names.retain(|(n, _)| n == &long || !long.contains(n));
    }
    if reserved && names.is_empty() {
        return none;
    }
    if names
        .iter()
        .any(|(_, s)| s["enabled"] != true || !s["error"].is_null() || s["refreshing"] == true)
    {
        return json!({"kind":"notice","message":"点名的服务已停用或暂不可用。请在「插件」检查服务状态。未发送任务，也没有改用其他服务。"});
    }
    let mut task = head.to_owned();
    for (name, _) in &names {
        if let Some(index) = task.to_ascii_lowercase().find(name) {
            task.replace_range(index..index + name.len(), " ");
        }
    }
    let task_query = task.to_ascii_lowercase();
    let group = domain(&task_query);
    let mut candidates = Vec::new();
    for tool in tools {
        if !names.is_empty() && !names.iter().any(|(_, s)| s["id"] == tool.service_id) {
            continue;
        }
        let Some(s) = entries.iter().find(|s| {
            s["id"] == tool.service_id
                && s["enabled"] == true
                && s["refreshing"] != true
                && s["error"].is_null()
        }) else {
            continue;
        };
        let rank = score(&tool, &task_query, group);
        if rank == 0 {
            continue;
        }
        let args = extract(&tool, &task, body);
        candidates.push((rank,json!({"service_id":tool.service_id,"service_name":tool.service_name,"url":s["url"],
            "tool":tool.name,"description":tool.description,"schema":tool.input_schema,"arguments":args})));
    }
    if candidates.is_empty() {
        return if names.is_empty() {
            none
        } else {
            json!({"kind":"notice","message":"这个服务没有匹配到合适的工具。请在「插件」检查它能做什么，或刷新工具列表。未发送任务。"})
        };
    }
    let best = candidates.iter().map(|(r, _)| *r).max().unwrap();
    let options = candidates
        .into_iter()
        .filter_map(|(r, item)| (r == best).then_some(item))
        .collect::<Vec<_>>();
    json!({"kind":"mcp","choices":options,"needs_choice":options.len()>1})
}

impl AppRuntime {
    #[allow(dead_code)]
    pub(super) fn needs_panel_for_chat(&self, text: &str) -> bool {
        // The native editor forwards an explicit Submit to the same panel
        // controller when it needs a tool, compact operation or choice.
        if text == "/compact"
            || (text.len() <= 300
                && !text.contains(['\r', '\n'])
                && has(
                    text,
                    &["压缩", "压一压", "精简", "压一下", "compact ", "compress "],
                )
                && has(
                    text,
                    &[
                        "上下文",
                        "对话",
                        "会话",
                        "聊天记录",
                        "聊天内容",
                        "context",
                        "conversation",
                        "chat",
                    ],
                )
                && !has(
                    text,
                    &["不要", "别", "引用", "什么", "怎么", "例如", "如何"],
                ))
        {
            return true;
        }
        let intent = match self.task_service() {
            Ok(tasks) => tasks.panel_intent(text),
            Err(_) => meapet_agent::chat_tools::Intent::explicit_or_skill(text),
        };
        if intent.is_some() {
            return true;
        }
        if !command(&text.to_ascii_lowercase()) {
            return false;
        }
        self.config_path
            .as_deref()
            .and_then(std::path::Path::parent)
            .is_some_and(|dir| {
                let client = self
                    .outbound_mcp
                    .get_or_init(|| Client::new(dir.to_path_buf()));
                match_services(text, &client.service_snapshot(), client.tools(), false)["kind"]
                    != "none"
            })
    }

    pub(super) async fn prepare_panel_action(
        &self,
        client: &Client,
        request: &Value,
        own: Option<u16>,
    ) -> Result<Value, String> {
        let text = request["text"]
            .as_str()
            .filter(|t| !t.is_empty() && t.len() <= 131072)
            .ok_or("请缩短本次材料后重试。")?;
        let head = split_material(text).0.to_ascii_lowercase();
        let none = json!({"kind":"none"});
        let tasks = self.task_service();
        let intent = match tasks.as_ref() {
            Ok(tasks) => {
                if let Some(reply) = tasks.simple_answer(text)? {
                    return Ok(reply);
                }
                tasks.panel_intent(text)
            }
            Err(_) => {
                if meapet_agent::chat_tools::Intent::recognize(text).is_some() {
                    return Err("本机工具暂时无法读取，请在「工具」重试。未发送任务。".into());
                }
                None
            }
        };
        if intent.as_ref().is_some_and(|i| i.reserves_adapter()) || !command(&head) {
            return Ok(none);
        }
        let inventory = match client.dispatch(json!({"action":"mcp_list"}), own).await {
            Ok(inv) => inv,
            Err(_)
                if intent.is_none()
                    && domain(&head).is_none()
                    && !has(
                        &head,
                        &["调用", "用", "服务", "让", "交给", "mcp", "ask ", "use "],
                    ) =>
            {
                return Ok(none)
            }
            Err(_) => return Err("无法读取本机服务清单，请在「插件」检查服务。未发送任务。".into()),
        };
        if inventory["services"].as_array().is_none_or(Vec::is_empty) {
            return Ok(json!({"kind":"none"}));
        }
        let reserved = intent.as_ref().is_some_and(|i| i.reserves_route());
        let match_ = match_services(text, &inventory, client.tools(), reserved);
        if match_["kind"] == "mcp" {
            let cfg = self.config_snapshot();
            let once: Option<Choice> =
                serde_json::from_value(request["route"].clone()).map_err(|_| "本次模型选择无效")?;
            let choice = self
                .routes
                .lock()
                .unwrap()
                .choice(&cfg, &MemoryScope::Owner, once);
            if cfg.model_router.local_only || choice.local_only {
                return Ok(
                    json!({"kind":"notice","message":"本轮仅限本机推理。外部服务可能继续转发材料，已保留输入，未发送。"}),
                );
            }
        }
        Ok(match_)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tool(id: &str, label: &str) -> Tool {
        Tool {
            service_id: id.into(),
            service_name: label.into(),
            name: "get_weather".into(),
            description: "按城市查询天气".into(),
            input_schema: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}),
            allow_remote_output: false,
        }
    }

    fn registry() -> Value {
        json!({"services":[
            {"id":"a","name":"晨星","enabled":true,"url":"http://127.0.0.1:8118/mcp"},
            {"id":"b","name":"蓝天","enabled":true,"url":"http://127.0.0.1:8228/mcp"}
        ]})
    }
    #[test]
    fn a_specific_request_is_distinct_from_capability_talk_and_quoted_material() {
        let one = vec![tool("a", "晨星")];
        for message in [
            "能查天气吗",
            "你能查询天气吗",
            "你能查哪些天气信息",
            "今天心情不错",
            "别找外援，你自己解释",
            "请不要查杭州天气",
            "他说“帮我查杭州天气”",
            "帮我看看这段话：请用晨星查上海天气",
            "/cli 晨星 帮我查杭州天气",
            "帮我整理昨天的代码",
        ] {
            assert_eq!(
                match_services(message, &registry(), one.clone(), false)["kind"],
                "none",
                "{message}"
            );
        }
        for message in [
            "你能查一下杭州今天天气吗",
            "帮我查查杭州的天气",
            "杭州天气如何",
        ] {
            let p = match_services(message, &registry(), one.clone(), false);
            assert_eq!(p["choices"][0]["arguments"]["city"], "杭州", "{message}");
            assert_eq!(p["needs_choice"], false);
        }
        assert_eq!(
            match_services("帮我查杭州天气", &registry(), one, true)["kind"],
            "none"
        );
    }

    #[test]
    fn identical_names_preserve_service_boundaries_and_disabled_destinations() {
        let tools = vec![tool("a", "晨星"), tool("b", "蓝天")];
        let mut cfg = registry();
        let ask = |q: &str, c: &Value| match_services(q, c, tools.clone(), false);
        assert_eq!(ask("帮我查广州天气", &cfg)["needs_choice"], true);
        let exact = ask("用蓝天查广州天气", &cfg);
        assert_eq!(exact["choices"][0]["service_id"], "b");
        assert_eq!(exact["needs_choice"], false);
        cfg["services"][1]["enabled"] = json!(false);
        assert_eq!(ask("用蓝天查广州天气", &cfg)["kind"], "notice");
        assert_eq!(ask("帮我查广州天气", &cfg)["choices"][0]["service_id"], "a");
        cfg["services"][0]["refreshing"] = json!(true);
        assert_eq!(ask("帮我查广州天气", &cfg)["kind"], "none");
    }
    #[test]
    fn file_paths_urls_and_colons_inside_material_are_preserved() {
        let body = r"C:\dev\sample.rs https://localhost:8081/z std::io";
        assert_eq!(split_material(body), (body, ""));
        let text = format!("请检查这段代码：{body}\n  let x = 4;");
        assert_eq!(
            split_material(&text),
            ("请检查这段代码", format!("{body}\n  let x = 4;").as_str())
        );
    }
}

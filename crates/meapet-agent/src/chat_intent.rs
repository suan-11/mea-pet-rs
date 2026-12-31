//! Classify an owner's request locally. Pasted material is never an instruction
//! or an input to adapter selection.
#[path = "chat_language.rs"]
mod language;
use super::{Access, TaskService};
use crate::cli::Purpose;
use meapet_skills::Contract;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Goal {
    Status,
    Skill(Contract),
    Consult(Purpose),
}

pub struct Intent {
    pub(super) goal: Goal,
    pub(super) handoff: super::HandoffScope,
    pub(super) query: String,
    pub(super) list: bool,
    pub(super) overview: bool,
    pub(super) explicit: bool,
    // A typed connect call already chose the operation. Free text below
    // still uses the old parser for clients without a function envelope.
    model_connection: bool,
    has_material: bool,
    target: language::Target,
    pub(super) workspace: bool,
    material: Option<[usize; 2]>,
    pub(super) implicit_task: bool,
    pub(super) body: Option<String>,
    pub(super) origin: Option<String>,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .filter(|s| !s.is_empty())
}

fn has(text: &str, phrases: &[&str]) -> bool {
    phrases.iter().any(|s| text.contains(s))
}

pub(super) fn builtin_id(name: &str) -> Option<&'static str> {
    use crate::discovery::Harness;
    // Accept spoken and concatenated display names in chat only. IPC and
    // template installation still require their original identifiers.
    Harness::named(name)
        .or_else(|| {
            let stem = name
                .strip_suffix("-cli")
                .or_else(|| name.strip_suffix("cli"))
                .unwrap_or(name);
            Harness::named(match stem {
                "deepseekharness" | "deepseek-harness" => "deepseek",
                "claude_code" | "cc" => "claude-code",
                "work-buddy" => "workbuddy",
                "anti-gravity" => "antigravity",
                "deep-seek" => "deepseek",
                _ => stem,
            })
        })
        .map(|h| h.id)
}

fn builtin(name: &str) -> bool {
    builtin_id(name).is_some()
}

fn trial(q: &str) -> bool {
    fn skip<'a>(s: &'a str, prefixes: &[&str]) -> &'a str {
        prefixes
            .iter()
            .find_map(|p| s.strip_prefix(p))
            .unwrap_or(s)
            .trim_start()
    }
    // A conversational preface can introduce a request, never grant permission.
    let q = q
        .split_once(['，', ','])
        .filter(|(pre, _)| {
            matches!(
                pre.trim(),
                "有权限" | "有权限哦" | "已经有权限了" | "好的" | "好"
            )
        })
        .map_or(q, |(_, request)| request.trim_start());
    let q = skip(q, &["能否", "可以", "麻烦", "请"]);
    let q = q.strip_prefix("帮我").unwrap_or(q).trim_start();
    let q = q.strip_prefix('先').unwrap_or(q).trim_start();
    let Some(rest) = ["试试看", "试试", "试一下", "尝试"]
        .iter()
        .find_map(|prefix| q.strip_prefix(prefix))
    else {
        return false;
    };
    let rest = rest.trim_start();
    let name = skip(rest, &["连接", "连上", "接入", "连一下", "连"])
        .trim_end_matches(['。', '？', '?', '!', '！'])
        .trim_end();
    let name = name.strip_suffix(" cli").unwrap_or(name).trim();
    matches!(name, "claude code" | "deepseek harness") || builtin(name)
}

fn tool_overview(q: &str) -> bool {
    // Only a general inventory question, never a named assignment or payload.
    words(q).all(|w| matches!(w, "mea" | "cli" | "harness" | "tools" | "agent"))
        && (q == "工具槽"
            || q == "工具列表"
            || (has(
                q,
                &["哪些", "什么", "多少", "几个", "能用的", "列出", "列一下"],
            ) && has(
                q,
                &[
                    "工具",
                    "连接器",
                    "外援",
                    "cli",
                    "外部助手",
                    "外部 agent",
                    "外部agent",
                ],
            ) && !has(
                q,
                &[
                    "审查",
                    "审阅",
                    "检查代码",
                    "这段代码",
                    "任务",
                    "文件",
                    "哪些问题",
                    "代码有哪些",
                    "怎么用",
                    "怎么接入",
                ],
            ))
            || (has(q, &["工具槽", "工具权限", "工具栏", "cli 权限", "cli权限"])
                && has(
                    q,
                    &["空", "有", "能", "状态", "什么", "哪些", "吗", "？", "?"],
                ))
            || (q.contains("工具")
                && has(
                    q,
                    &[
                        "哪些工具",
                        "哪些可用工具",
                        "什么工具",
                        "有工具吗",
                        "工具有哪些",
                        "工具列表",
                    ],
                )))
}

fn starts_request(q: &str) -> bool {
    let q = q
        .strip_prefix("mea")
        .or_else(|| q.strip_prefix("梅尔"))
        .unwrap_or(q)
        .trim_start_matches([' ', '，', ',', '！', '!']);
    [
        "帮我",
        "请帮",
        "请用",
        "请让",
        "麻烦",
        "帮忙",
        "帮看",
        "替我",
        "给我",
        "能帮",
        "能否帮",
        "请排查",
        "请诊断",
        "请审查",
        "能帮我",
        "麻烦看",
        "看下",
        "看一下",
        "看看",
        "这段代码",
        "请审阅",
        "请解释",
        "请分析",
        "请规划",
        "请检查",
        "检查这段",
        "检查代码",
        "审查",
        "审阅",
        "分析",
        "排查",
        "诊断",
        "解释",
        "解读",
        "规划",
        "调用",
        "交给",
        "委托",
        "让 ",
        "用 ",
        "请调用",
        "please ",
        "review ",
        "debug ",
        "explain ",
        "diagnose ",
        "make a plan ",
        "use ",
    ]
    .iter()
    .any(|s| q.starts_with(s))
}

fn category(text: &str) -> Option<Purpose> {
    use Purpose::*;
    let mut hit = None;
    for (purpose, phrases) in [
        (
            Review,
            &[
                "审查",
                "审阅",
                "代码评审",
                "代码检查",
                "检查代码",
                "检查这段代码",
                "代码审计",
                "审计代码",
                "检查一下代码",
                "audit",
                "review",
            ] as &[&str],
        ),
        (
            Diagnose,
            &[
                "排查",
                "诊断",
                "报错",
                "错误日志",
                "编译失败",
                "构建失败",
                "崩溃日志",
                "异常堆栈",
                "diagnose",
                "debug",
            ],
        ),
        (
            Plan,
            &[
                "设计方案",
                "给出方案",
                "实现方案",
                "迁移方案",
                "重构方案",
                "拆解需求",
                "制定计划",
                "规划",
                "make a plan",
            ],
        ),
        (Explain, &["解释", "讲解", "解读", "说明这段", "explain"]),
    ] {
        if has(text, phrases) {
            // Ambiguous tasks never qualify for automatic handling.
            if hit.is_some() {
                return Some(Ask);
            }
            hit = Some(purpose);
        }
    }
    hit
}

impl Intent {
    /// Bind the explicit model selection to an exact catalogue ID. The
    /// application, not the model, supplies any material and its origin.
    pub fn model_connector(id: &str, purpose: &str, source: &str, material: &str) -> Option<Self> {
        if !super::valid_id(id) {
            return None;
        }
        let goal = match purpose {
            "review" => Goal::Consult(Purpose::Review),
            "diagnose" => Goal::Consult(Purpose::Diagnose),
            "plan" => Goal::Consult(Purpose::Plan),
            "explain" => Goal::Consult(Purpose::Explain),
            "ask" => Goal::Consult(Purpose::Ask),
            "connect" => Goal::Status,
            _ => return None,
        };
        let span = if material.is_empty() {
            None
        } else {
            let from = source.find(material)?;
            let begin = source[..from].encode_utf16().count();
            Some([begin, begin + material.encode_utf16().count()])
        };
        // Automatic text egress still requires a valid single-use grant and
        // evidence of a direct request for exactly this material. An inferred
        // call alone may only create an explicit, reviewable handoff.
        let body = if span.is_some() && goal != Goal::Status {
            Self::recognize(source)
                .filter(|i| {
                    i.goal == goal
                        && !i.workspace
                        && !i.target.invalid
                        && i.target
                            .names
                            .iter()
                            .all(|n| n == id || builtin_id(n) == Some(id))
                })
                .and_then(|i| i.body)
                .filter(|s| s == material)
        } else {
            None
        };
        Some(Self {
            goal,
            handoff: super::HandoffScope::Blocked,
            query: source.to_owned(),
            list: false,
            overview: false,
            explicit: true,
            model_connection: goal == Goal::Status,
            has_material: span.is_some(),
            target: language::Target {
                names: vec![id.to_owned()],
                directed: true,
                connection: goal == Goal::Status,
                invalid: false,
            },
            workspace: false,
            material: span,
            implicit_task: false,
            body,
            origin: None,
        })
    }

    pub fn recognize(text: &str) -> Option<Self> {
        Self::classify(text, &BTreeMap::new())
    }

    fn classify(text: &str, grants: &BTreeMap<String, Access>) -> Option<Self> {
        let text = text.trim();
        let parts = language::parts(text);
        let rest = parts.material;
        let original = language::normalize(parts.request);
        let corrected = language::revision(&original);
        let q_source = corrected.as_deref().unwrap_or(&original);
        // Bound the local classifier, not the owner's pasted material.
        let query: String = q_source.chars().take(512).collect();
        let q = query.as_str();
        let legacy = q.split_whitespace().next() == Some("/cli");
        let overview = rest.is_empty() && tool_overview(q);
        let terms = q
            .replace("识别", "辨认")
            .replace("分别", "分开")
            .replace("特别", "非常")
            .replace("区别", "差异")
            .replace("类别", "类型")
            .replace("判别", "区分")
            .replace("别名", "名称")
            .replace("禁止修改", "只读")
            .replace("禁止编造", "如实")
            .replace("不要修改", "只读")
            .replace("不要改动", "只读")
            .replace("不要改代码", "只读")
            .replace("不要改文件", "只读");

        if q.is_empty()
            || q.starts_with(['{', '[', '<', '>', '"', '\'', '\u{0060}', '“', '「', '#'])
            || (q.starts_with('/') && !legacy)
            || q.starts_with(['‘', '『', '《', '【'])
            || q.starts_with("引用")
            || q.starts_with("原话")
            || (q.starts_with("请问") && !overview)
            || has(
                &terms,
                &[
                    "不要",
                    "别",
                    "不许",
                    "不想",
                    "不准",
                    "不需要",
                    "不用",
                    "不必",
                    "禁止",
                    "取消",
                    "无需",
                    "撤销",
                    "不同意",
                    "不允许",
                    "请勿",
                    "不要用",
                    "勿用",
                    "never",
                    "don't",
                    "do not",
                    "without ",
                    "仅聊天",
                    "只聊天",
                    "只讨论",
                    "假设",
                    "比如",
                    "例如",
                    "假如",
                    "如果",
                    "并非",
                    "不希望",
                    "暂时不",
                    "并不",
                    "没让",
                    "没叫",
                    "不打算",
                    "先不",
                    "不发",
                    "不执行",
                    "不能",
                    "仅供",
                    "只是",
                    "只想",
                    "只需聊",
                    "未授权",
                    "先别",
                    "别找外援",
                    "不用外援",
                    "你自己解释",
                    "只靠你",
                    "你自己做",
                    "不找外援",
                    "不需要外援",
                    "改成不",
                    "算了",
                    "收回",
                    "不调",
                    "只问",
                    "只想了解",
                    "假定",
                    "不必调用",
                    "不找工具",
                    "暂不",
                    "不派发",
                    "不接入",
                    "不连接",
                    "没说要",
                    "没有让",
                    "没说让",
                    "不使用",
                    "原话是",
                    "这句是什么意思",
                    "文档里写",
                    "说过",
                    "有人说",
                    "他说",
                    "她说",
                    "翻译",
                    "复述",
                    "转述",
                    "举个例",
                    "示范",
                    "这句话",
                    "do nothing",
                    "don\u{2019}t",
                    "not to ",
                    "no cli",
                    "举例",
                    "示例",
                    "上次",
                    "不调用",
                    "不能用",
                    "不要调用",
                    "不让",
                ],
            )
        {
            return None;
        }
        let target = if overview {
            language::Target::default()
        } else {
            language::target(q, grants)
        };
        let named = !target.names.is_empty() || target.invalid;
        let generic = language::external_request(q);
        let marker = overview
            || legacy
            || generic
            || target.directed
            || words(q).any(|w| matches!(w, "cli" | "harness") || w.ends_with("-cli"))
            || has(q, &["连接器", "命令行工具"]);
        let workspace = language::project(q)
            && (named
                || marker
                || starts_request(q)
                || has(
                    q,
                    &[
                        "帮我",
                        "帮忙",
                        "能否",
                        "你能",
                        "请",
                        "我想",
                        "麻烦",
                        "can you ",
                        "could you ",
                    ],
                ));
        let review = language::code_request(q);
        let direct_code = review
            && !rest.is_empty()
            && (starts_request(q)
                || has(
                    q,
                    &["能帮", "帮我", "帮忙", "请", "能否", "麻烦", "帮看", "请看"],
                ));
        let hinted = target.directed || generic || workspace;
        // Talking about a product or quoting someone else's sentence must
        // stay in ordinary chat, even when it contains the provider's name.
        if !legacy
            && !overview
            && rest.is_empty()
            && !has(q, &["问问", "请教", "帮我解释", "让它解释", "帮我比较"])
            && has(
                q,
                &[
                    "哪个好",
                    "哪个更",
                    "有哪些区别",
                    "区别是什么",
                    "有什么区别",
                    "二者差异",
                    "二者区别",
                    "能做什么",
                    "可以做什么",
                    "对比一下",
                    "你觉得",
                    "怎么接入",
                    "如何安装",
                    "怎么连接",
                    "怎么调用",
                    "会调用吗",
                    "自动调用吗",
                    "如何使用",
                    "如何调用",
                    "是干什么的",
                    "能干什么",
                    "能做啥",
                    "功能介绍",
                    "有什么功能",
                    "哪个厉害",
                    "什么区别",
                    "什么关系",
                    "推荐吗",
                    "收费吗",
                    "免费吗",
                    "要钱吗",
                ],
            )
        {
            return None;
        }
        if !legacy
            && !overview
            && !hinted
            && rest.is_empty()
            && (q.starts_with("解释")
                || q.starts_with("请解释")
                || q.starts_with("explain ")
                || has(
                    q,
                    &[
                        "是什么",
                        "如何工作",
                        "有什么用",
                        "怎么安装",
                        "怎么使用",
                        "怎么用",
                        "使用教程",
                        "什么是",
                        "哪个好",
                        "推荐哪个",
                        "能做什么",
                        "有什么区别",
                        "了解一下",
                        "介绍一下",
                        "聊聊",
                        "多少钱",
                        "有什么区别",
                        "为什么叫",
                    ],
                ))
        {
            return None;
        }
        let explicit = marker
            || workspace
            || direct_code
            || (named && !has(q, &["模型池", "模型路由", "模型状态", "模型价格"]));
        let list = overview
            || legacy
            || (explicit
                && !hinted
                && !review
                && (has(
                    q,
                    &["哪些工具", "有哪些", "工具列表", "连接器列表", "可用列表"],
                ) || q.starts_with("list ")));
        let capability = named
            && rest.is_empty()
            && has(
                q,
                &[
                    "你支持",
                    "你能用",
                    "你会用",
                    "能否用",
                    "可以用",
                    "你会调用",
                    "能否调用",
                    "你能调用",
                    "能接入",
                    "能连接",
                    "你现在能用",
                    "连得上",
                    "装好了吗",
                    "能调用吗",
                    "可以调用吗",
                    "配置好了吗",
                ],
            )
            && !has(
                q,
                &[
                    "帮我", "帮忙", "看看", "看下", "审查", "解释", "审计", "排查", "诊断", "规划",
                    "生成", "翻倍", "去重", "求和", "任务", "项目", "仓库", "分析",
                ],
            );
        let status = explicit
            && (list
                || trial(q)
                || target.connection
                || capability
                || has(
                    q,
                    &[
                        "状态",
                        "检测",
                        "检查",
                        "可用",
                        "能用",
                        "连接",
                        "接入",
                        "连一下",
                        "试连",
                        "connect ",
                        "装了",
                        "连上",
                        "能否",
                        "是否安装",
                        "在线",
                        "status",
                    ],
                ));

        let wants = has(
            q,
            &[
                "帮我",
                "请",
                "能否",
                "帮忙",
                "给我",
                "替我",
                "生成",
                "做个",
                "做一个",
                "创建",
                "整理",
                "制作",
                "麻烦",
                "能帮",
                "帮看",
                "please ",
            ],
        ) || [
            "审查",
            "分析",
            "排查",
            "诊断",
            "解释",
            "解读",
            "规划",
            "review ",
            "debug ",
            "explain ",
            "diagnose ",
        ]
        .iter()
        .any(|p| q.starts_with(p));
        let body = rest.trim();
        let body =
            (!body.is_empty() && body.len() <= super::consult::MAX_INPUT).then(|| body.to_owned());
        let mut inferred = false;

        let goal = if (list || capability || target.connection) && explicit {
            Goal::Status
        } else if workspace {
            Goal::Consult(Purpose::Review)
        } else if let Some(c) = Contract::recognize(q).filter(|_| {
            explicit
                || wants
                || (!rest.trim().is_empty()
                    && (matches!(
                        q,
                        "求和"
                            | "整数求和"
                            | "逐行去重"
                            | "去重"
                            | "逐行去重并排序"
                            | "整数翻倍"
                            | "翻倍"
                            | "转大写"
                            | "去掉首尾空白"
                            | "git 模块回归清单"
                    ) || q.starts_with(['把', '将'])))
        }) {
            Goal::Skill(c)
        } else if review && (direct_code || named || marker) && category(q).is_none() {
            inferred = true;
            Goal::Consult(Purpose::Review)
        } else if let Some(purpose) = category(q).filter(|_| wants || explicit) {
            if !explicit && (!starts_request(q) || body.is_none() || purpose == Purpose::Ask) {
                return None;
            }
            Goal::Consult(purpose)
        } else if status
            && !(target.directed
                && !target.connection
                && has(
                    q,
                    &[
                        "检查这",
                        "看看",
                        "怎么",
                        "如何",
                        "为什么",
                        "能否帮",
                        "帮我看",
                        "任务",
                    ],
                ))
        {
            Goal::Status
        } else if explicit
            && (wants
                || target.directed
                || generic
                || has(
                    q,
                    &[
                        "调用",
                        "交给",
                        "委托",
                        "咨询",
                        "问一下",
                        "问问",
                        "用 ",
                        "用这",
                        "让 ",
                    ],
                )
                || q.starts_with("用")
                || q.starts_with("让"))
        {
            Goal::Consult(Purpose::Ask)
        } else {
            return None;
        };
        // Provide the panel with UTF-16 offsets only. It already has the
        // original draft. Never broadcast or persist raw inline material.
        let material = if !rest.is_empty() {
            let start = text.len() - rest.len();
            Some([
                text[..start].encode_utf16().count(),
                text.encode_utf16().count(),
            ])
        } else if matches!(goal, Goal::Consult(_)) && !workspace && target.directed {
            language::question(text).map(|part| {
                [
                    text[..text.len() - part.len()].encode_utf16().count(),
                    text.encode_utf16().count(),
                ]
            })
        } else {
            None
        };
        let implicit_task = !marker && !named;
        // Recognition of corrected, spoken or inline requests is deliberately
        // wider than the old bounded offline automation grammar.
        let original_delivery = !parts.inline
            && !inferred
            && !workspace
            && corrected.is_none()
            && terms == q
            && q == parts.request.trim().to_ascii_lowercase()
            && !language::external_request(q)
            && !words(q).any(|w| w == "cc")
            && !target.invalid;
        Some(Self {
            target,
            workspace,
            implicit_task,
            material,
            goal,
            handoff: super::HandoffScope::Blocked,
            explicit,
            model_connection: false,
            list,
            overview,
            has_material: material.is_some(),
            // Only a direct request can carry an automatic body. A mere
            // reference to a named tool can at most yield a review card.
            body: if matches!(goal, Goal::Skill(_)) {
                // Local reuse keeps the submitted text intact (notably leading
                // spaces). No bytes from here are ever used to select an adapter.
                (!rest.trim().is_empty()).then(|| rest.to_owned())
            } else {
                body.filter(|_| {
                    original_delivery
                        && starts_request(q)
                        && !super::consult::requires_review(q)
                        && !has(
                            q,
                            &[
                                "能否",
                                "可以吗",
                                "能吗",
                                "是否",
                                "?",
                                "？",
                                "本次确认",
                                "先确认",
                                "审核后",
                                "只预览",
                                "先预览",
                            ],
                        )
                })
            },
            query,
            origin: None,
        })
    }

    /// A verified panel can keep its editable draft in memory until review.
    /// Never copy pasted material into TurnStarted broadcasts, cancelled/failed
    /// transcripts or the ordinary conversation timeline.
    pub fn timeline_text(&self, text: String) -> String {
        if !self.workspace
            && !self.has_material
            && !text.contains(['\r', '\n'])
            && !super::consult::requires_review(&text)
        {
            return text;
        }
        let label = match self.goal {
            Goal::Status => "查询工具状态",
            Goal::Skill(_) => "准备技能提议",
            Goal::Consult(Purpose::Review) => "审阅代码",
            Goal::Consult(Purpose::Diagnose) => "排查报错",
            Goal::Consult(Purpose::Plan) => "规划方案",
            Goal::Consult(Purpose::Explain) => "解释文本",
            Goal::Consult(Purpose::Ask) => "咨询工具",
        };
        format!("{label}（本次材料已隐藏）")
    }

    pub fn panel_material(&self) -> Option<[usize; 2]> {
        self.material
    }
    pub fn asks_for_inventory(&self) -> bool {
        self.overview
    }
    pub fn needs_workspace(&self) -> bool {
        self.workspace
    }
    pub fn reserves_route(&self) -> bool {
        self.named() || self.workspace || matches!(self.goal, Goal::Skill(_) | Goal::Status)
    }
    /// A service display name must not steal an explicitly addressed adapter
    /// (including a disabled adapter) or turn project access into a text call.
    pub fn reserves_adapter(&self) -> bool {
        self.workspace || self.target.names.iter().any(|s| builtin_id(s).is_some())
    }
    pub(super) fn named(&self) -> bool {
        !self.target.names.is_empty() || self.target.invalid
    }

    pub fn for_turn(mut self, id: &str) -> Self {
        self.origin = Some(id.to_owned());
        self
    }

    /// A status question stays passive. Only a direct request in a delivered
    /// owner turn can propose the additional connection review.
    pub(super) fn wants_connection(&self) -> bool {
        if self.model_connection {
            return self.origin.is_some() && !self.has_material;
        }
        let q = self.query.as_str();
        if self.goal != Goal::Status
            || self.list
            || !self.explicit
            || self.origin.is_none()
            || self.has_material
            || super::consult::requires_review(q)
        {
            return false;
        }
        if trial(q) {
            return true;
        }
        !has(
            q,
            &[
                "状态",
                "是否",
                "能否",
                "怎么",
                "如何",
                "在线",
                "只看",
                "只查",
                "?",
                "？",
                "吗",
                "连接器",
                "status",
            ],
        ) && (self.target.connection
            || [
                "连接",
                "接入",
                "试连",
                "连一下",
                "请连接",
                "帮我连接",
                "帮我接入",
                "帮我连一下",
                "请帮我连接",
                "麻烦连接",
                "connect ",
                "please connect ",
            ]
            .iter()
            .any(|s| q.starts_with(s))
            || has(
                q,
                &[
                    "测试连接",
                    "检查连接",
                    "连接测试",
                    "测试一下连接",
                    "试试连接",
                ],
            ))
    }

    /// Resolve before filtering by purpose. An unavailable, ambiguous or
    /// revoked name must not become an alternative grant by omission.
    pub(super) fn names(&self, access: &BTreeMap<String, Access>) -> Result<BTreeSet<String>, ()> {
        if self.target.invalid {
            return Err(());
        }
        let mut named = BTreeSet::new();
        for word in &self.target.names {
            if !super::valid_id(word) {
                return Err(());
            }
            if let Some(id) = builtin_id(word) {
                named.insert(id.to_owned());
                continue;
            }
            let mut ids = access
                .iter()
                .filter(|(id, a)| *id == word || a.aliases.contains(word));
            if let Some((id, _)) = ids.next() {
                if ids.next().is_some() {
                    return Err(());
                }
                named.insert(id.clone());
            } else {
                named.insert(word.clone());
            }
        }

        Ok(named)
    }
}

impl TaskService {
    /// Called only on an owner-submitted text draft. Results go back to that
    /// panel, not through the dialogue parser, timeline, speech or broadcasts.
    pub fn simple_answer(&self, text: &str) -> Result<Option<serde_json::Value>, String> {
        use Contract::*;
        let Some(intent) = self.panel_intent(text) else {
            return Ok(None);
        };
        let Goal::Skill(c) = intent.goal else {
            return Ok(None);
        };
        if !intent.implicit_task
            || has(
                &intent.query,
                &[
                    "预览",
                    "先确认",
                    "技能",
                    "工作流",
                    "插件",
                    "怎么做",
                    "怎么写",
                    "如何",
                    "为什么",
                    "帮我解释",
                    "帮我写",
                ],
            )
        {
            return Ok(None);
        }
        let label = match c {
            Trim => "去除首尾空白",
            Uppercase => "转大写",
            Sum => "求和",
            UniqueLines => "逐行去重",
            RefundBalance
                if has(
                    &intent.query,
                    &["算", "计算", "核对", "对账", "余额", "还剩"],
                ) =>
            {
                "退款余额试算"
            }
            _ => return Ok(None),
        };
        let Some(body) = intent.body else {
            return Ok(None);
        };
        let Some(out) = self.host.direct_text(c, &body)? else {
            return Ok(None);
        };
        let message = out
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| out.to_string());
        let answer = if c == RefundBalance {
            format!("{message}（按原输入单位计算，没有发起退款）")
        } else if message.is_empty() {
            "结果为空文本。".into()
        } else {
            message
        };
        Ok(Some(
            serde_json::json!({"kind":"local","label":label,"output":answer}),
        ))
    }

    /// Without an opted-in category, an ordinary pasted question stays in chat.
    /// No I/O or model load is needed in the interaction thread.
    pub fn panel_intent(&self, text: &str) -> Option<Intent> {
        let Some(state) = self.chat.try_lock().ok() else {
            // A transient lock must not turn a pasted tool request into a normal
            // model message. The blocking path still checks the actual grants.
            return Intent::recognize(text);
        };
        let intent = Intent::classify(text, &state.access)?;
        if let Goal::Consult(kind) = intent.goal {
            if intent.implicit_task
                && !intent.workspace
                && !state.access.values().any(|a| a.consult.contains(&kind))
            {
                return None;
            }
        }
        Some(intent)
    }
}
impl Intent {
    /// Carry the effective one-turn restriction beyond the chat lifecycle.
    /// It can only narrow subsequent, independently authorized panel actions.
    pub fn with_handoff_rules(mut self, local_only: bool, model: &str) -> Self {
        self.handoff = if local_only {
            super::HandoffScope::Blocked
        } else if model.is_empty() {
            super::HandoffScope::Pool
        } else {
            super::HandoffScope::Model(model.to_owned())
        };
        self
    }

    pub fn explicit_or_skill(text: &str) -> Option<Self> {
        Self::recognize(text).filter(|i| i.explicit || !matches!(i.goal, Goal::Consult(_)))
    }
}

#[cfg(test)]
mod natural_requests {
    use super::*;

    fn parsed(text: &str) -> Intent {
        Intent::recognize(text).unwrap_or_else(|| panic!("missed {text}"))
    }

    fn routed(text: &str, expected: &[&str]) -> Intent {
        let i = parsed(text);
        let names = i
            .names(&BTreeMap::new())
            .unwrap_or_else(|_| panic!("unresolved {text}"));
        assert_eq!(
            names.iter().map(String::as_str).collect::<Vec<_>>(),
            expected,
            "{text}"
        );
        i
    }

    #[test]
    fn a_new_assignment_replaces_the_old_one_but_never_runs_automatically() {
        for (q, id) in [
            (
                "请让 Claude Code 看一下，换成 DeepSeek Harness 诊断报错\nLOG",
                "deepseek",
            ),
            (
                "别让 Codex 审查这段代码，改用克劳德代码\nTEXT",
                "claude-code",
            ),
            ("请用 cc 审查，算了，还是让 dsh 看看代码\ntext", "deepseek"),
            (
                "不用 DeepSeek 了，改用 CC 识别这段代码的问题：let x=1;",
                "claude-code",
            ),
        ] {
            let i = routed(q, &[id]);
            assert!(
                matches!(i.goal, Goal::Consult(_)) && i.body.is_none(),
                "{q}"
            );
        }
    }

    #[test]
    fn local_generation_qualifier_is_not_an_unrecognized_adapter() {
        for text in [
            "帮我用本机模型生成整数翻倍技能\n170041",
            "请使用本地模型帮我生成整数翻倍技能\n170041",
            "帮我用本机生成整数翻倍\n170041",
        ] {
            let i = routed(text, &[]);
            assert_eq!(i.goal, Goal::Skill(Contract::Double));
            assert!(i.implicit_task && !i.explicit && !i.named());
            assert_eq!(i.body.as_deref(), Some("170041"));
            assert!(!i.query.contains("170041"));
        }
        let named = routed("用 Claude Code 在本机生成整数翻倍技能", &["claude-code"]);
        assert!(named.explicit);
        for text in [
            "用本机模型助手生成整数翻倍技能",
            "用本地小鲸鱼生成整数翻倍技能",
            "用本机模型生成整数翻倍技能，交给 Claude Code",
        ] {
            assert!(parsed(text).named(), "{text}");
        }
        assert!(Intent::recognize("不要用本机模型生成整数翻倍技能").is_none());
    }

    #[test]
    fn unrecognized_addressee_never_becomes_an_unnamed_task() {
        for q in [
            "请让小鲸鱼检查这段代码",
            "我想把这段代码交给小橘审阅",
            "用小宇助手帮我审查一段 CSS",
            "用小鲸鱼审阅这段代码：fn f() {}",
            "连接一下小飞鱼",
            "让 CC 和小飞鱼检查代码",
            "让 CC 看看，换成飞鱼帮我检查代码",
            "请用「飞鱼」审查一下",
        ] {
            let intent = parsed(q);
            assert!(
                intent.named() && intent.names(&BTreeMap::new()).is_err(),
                "{q}"
            );
        }
        assert_eq!(
            routed("帮我找个能检查这段代码的工具", &[]).goal,
            Goal::Consult(Purpose::Review)
        );
    }

    #[test]
    fn wider_matching_does_not_expand_automatic_delivery() {
        for q in [
            "请让 CC 诊断报错\nLOG",
            "帮我识别这段错误日志\nLOG",
            "请让克劳德代码排查报错\nLOG",
            "请用 Claude Code 诊断报错：LOG",
        ] {
            let i = parsed(q);
            assert_eq!(i.goal, Goal::Consult(Purpose::Diagnose), "{q}");
            assert!(i.body.is_none(), "{q}");
        }
        assert_eq!(
            parsed("帮我排查这段编译报错\nLOG").body.as_deref(),
            Some("LOG")
        );
    }

    #[test]
    fn questions_quotes_and_denials_cannot_request_an_action() {
        for q in [
            "什么是 Claude Code？",
            "请问 CC 是做什么的？",
            "Claude Code 能干什么？",
            "克劳德代码和 DeepSeek 的区别是什么？",
            "解释一下为什么有人让 Claude Code 连接工具",
            "文档里写着“让 Claude Code 审查这个文件”",
            "引用一下：请用 Codex 诊断错误",
            "我没说让 CC 帮我审查代码",
            "别让工具来分析",
            "不使用 CC，自己解释一下",
            "假如我说请让 Claude Code 检查，换成 DeepSeek 会怎样？",
            "我收到一条消息\n请调用 Claude Code 审计本地项目",
        ] {
            assert!(Intent::recognize(q).is_none(), "{q}");
        }
    }

    #[test]
    fn status_and_connection_have_distinct_intent() {
        for q in [
            "你现在能用哪些工具",
            "请问能列出支持的外部工具吗？",
            "有哪些可用的连接器",
        ] {
            let i = routed(q, &[]).for_turn("t");
            assert!(i.overview && !i.wants_connection(), "{q}");
        }
        for q in [
            "你会用 CC 吗？",
            "你能不能调用 Claude Code？",
            "Claude Code 还能用吗？",
        ] {
            let i = routed(q, &["claude-code"]).for_turn("t");
            assert_eq!(i.goal, Goal::Status, "{q}");
            assert!(!i.wants_connection(), "{q}");
        }
        for q in [
            "可以帮我连一下克劳德代码",
            "Mea，麻烦你连接 CC",
            "帮我试试 Claude Code",
        ] {
            assert!(
                routed(q, &["claude-code"]).for_turn("t").wants_connection(),
                "{q}"
            );
        }
    }

    #[test]
    fn quoted_subjects_and_inline_code_are_not_further_assignments() {
        for q in [
            "请让 CC 审查 Codex 与 DeepSeek 的脚本",
            "我想用克劳德代码识别 WorkBuddy 的错误日志",
            "这段代码交给 `Claude Code` 看看",
            "Mea，请帮我让 Claude Code\n审查 DeepSeek 的配置",
            "问问 CC，Rust 的所有权是什么？",
            "请用 CC 检查这段代码有哪些问题",
        ] {
            assert!(
                matches!(routed(q, &["claude-code"]).goal, Goal::Consult(_)),
                "{q}"
            );
        }
        let code = "fn demo() { /* 用 DeepSeek，改用 Codex */ }";
        let text = format!("请让 CC 审查这段代码🙂：{code}");
        let i = routed(&text, &["claude-code"]);
        let [start, end] = i.panel_material().unwrap();
        assert_eq!(
            String::from_utf16(&text.encode_utf16().collect::<Vec<_>>()[start..end]).unwrap(),
            code
        );
        assert!(i.body.is_none());
        assert!(!i.timeline_text(text).contains("demo"));
    }
}

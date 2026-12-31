//! The native editor only prepares typed input. SkillHost still owns validation,
//! version matching, worker isolation, approval and retention.
use crate::ui::{Ctx, Event, Page, Ui};
use serde_json::{json, Value};

#[derive(Default)]
pub struct Screen {
    entries: Vec<Value>,
    selected: String,
    current: String,
    sequence: u64,
    pending: Option<String>,
    worker: bool,
    import: Option<String>,
    error: String,
    message: String,
}

// Reject remote paths, device names, alternate streams and ambiguous Windows
// normalization before probing a volume or opening any path component.
fn ordinary_path(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() < 4
        || !b[0].is_ascii_alphabetic()
        || b[1] != b':'
        || b[2] != b'\\'
        || value.encode_utf16().count() >= 260
        || value[2..].contains([':', '/', '*', '?', '"', '|', '<', '>'])
    {
        return false;
    }
    value[3..].split('\\').all(|part| {
        let device = part.split('.').next().unwrap_or("").trim().to_uppercase();
        let numbered = device
            .strip_prefix("COM")
            .or_else(|| device.strip_prefix("LPT"));
        !part.is_empty()
            && !part.ends_with([' ', '.'])
            && !part.chars().any(char::is_control)
            && !matches!(
                device.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
            )
            && !numbered.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    })
}

#[cfg(windows)]
pub(crate) fn read_package(value: &str) -> Result<String, &'static str> {
    use std::io::Read;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let bad = "请选择本地磁盘上的普通文件，不支持链接或网络路径。";
    if !ordinary_path(value) {
        return Err(bad);
    }
    let drive: Vec<_> = value[..3].encode_utf16().chain([0]).collect();
    // SAFETY: the validated drive root is a live NUL-terminated UTF-16 buffer.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 6) {
        return Err(bad);
    }
    let path = std::path::Path::new(value);
    for parent in path.ancestors().skip(1) {
        let meta = std::fs::symlink_metadata(parent).map_err(|_| bad)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_dir() {
            return Err(bad);
        }
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| bad)?;
    let meta = f.metadata().map_err(|_| bad)?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(bad);
    }
    let limit = "文件不能超过 64 KiB。";
    if meta.len() > 65536 {
        return Err(limit);
    }
    let mut body = String::new();
    f.take(65537)
        .read_to_string(&mut body)
        .map_err(|_| "文件应使用 UTF-8 文本编码。")?;
    if body.len() > 65536 {
        return Err(limit);
    }
    Ok(body)
}

#[cfg(not(windows))]
pub(crate) fn read_package(_: &str) -> Result<String, &'static str> {
    Err("请使用原生 Windows 面板导入。")
}

fn imported_task(package: &str, cx: &Ctx) -> Result<Value, &'static str> {
    let (goal, input) = match cx.get("skill_goal").as_str() {
        "module_checklist" => (json!("module_checklist"), "text"),
        "sorted_unique" => (json!("sorted_unique"), "text"),
        "double" => (json!("double"), "integer"),
        "scale" => {
            let n = cx
                .get("skill_factor")
                .parse::<i64>()
                .ok()
                .filter(|v| (-1000000..=1000000).contains(v))
                .ok_or("请先填写有效倍率。")?;
            (json!({"scale":{"factor":n}}), "integer")
        }
        _ => return Err("请先选择验收目标。"),
    };
    let material = parse(input, &cx.get("skill_material"))?;
    Ok(
        json!({"action":"start","source":{"kind":"package","package":package,"contract":goal},
        "input":material,"read_once":true,"preview_once":true}),
    )
}

fn key(item: &Value) -> &str {
    item["sig"].as_str().or(item["id"].as_str()).unwrap_or("")
}

fn kind(item: &Value) -> &str {
    item["input"]
        .as_str()
        .unwrap_or_else(|| match &item["example"] {
            Value::Number(_) => "integer",
            Value::Object(_) => "ledger",
            Value::Array(a) if a.first().is_some_and(Value::is_number) => "integers",
            Value::Array(_) => "lines",
            _ => "text",
        })
}

fn sample(item: &Value) -> String {
    let example = &item["example"];
    match example {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("\r\n"),
        Value::Object(_) if kind(item) == "ledger" => {
            let mut rows = vec![example["original"].to_string()];
            for r in example["refunds"].as_array().into_iter().flatten() {
                rows.push(format!(
                    "{} {}",
                    r["id"].as_str().unwrap_or_default(),
                    r["amount"]
                ));
            }
            rows.join("\r\n")
        }
        _ => String::new(),
    }
}

fn parse(kind: &str, raw: &str) -> Result<Value, &'static str> {
    if raw.is_empty() {
        return Err("请先填入要处理的内容，也可以使用示例。");
    }
    if raw.len() > 32768 {
        return Err("本次内容超出 32 KiB，请分批处理。");
    }
    let number = |s: &str| {
        s.trim()
            .parse::<i64>()
            .map_err(|_| "请填写整数，并检查数字范围。")
    };
    Ok(match kind {
        "text" => json!(raw),
        "integer" => json!(number(raw)?),
        "integers" => {
            let mut nums = Vec::new();
            for word in raw.split([',', '，']) {
                if word.trim().is_empty() {
                    return Err("两个逗号之间需要填写整数。");
                }
                for part in word.split_whitespace() {
                    nums.push(number(part)?);
                }
            }
            json!(nums)
        }
        "lines" => json!(raw.lines().collect::<Vec<_>>()),
        "ledger" => {
            let mut lines = raw.lines().map(str::trim).filter(|s| !s.is_empty());
            let original = number(lines.next().unwrap_or_default())?;
            let mut refunds = Vec::new();
            for line in lines {
                let mut cols = line.split_whitespace();
                let (Some(id), Some(amount), None) = (cols.next(), cols.next(), cols.next()) else {
                    return Err("首行填写原金额，后面每行填写一条编号和金额，用空格隔开。");
                };
                refunds.push(json!({"id":id,"amount":number(amount)?}));
            }
            json!({"original":original,"refunds":refunds})
        }
        _ => return Err("这个版本暂不支持该输入类型。"),
    })
}

fn prepare(item: &Value, raw: &str, rollback: bool, factor: &str) -> Result<Value, &'static str> {
    let input = parse(kind(item), raw)?;
    let id = &item["id"];
    let source = if rollback {
        if item["rollback"] != true {
            return Err("没有可以回退的版本。");
        }
        json!({"kind":"rollback","id":id})
    } else if item["sig"].is_string() {
        json!({"kind":"draft","sig":item["sig"]})
    } else if item["active"] != true {
        json!({"kind":"restore","id":id})
    } else {
        let mut source = json!({"kind":"installed","id":id});
        if let Some(original) = item["factor"].as_i64() {
            let n = factor
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|v| (-1000000..=1000000).contains(v))
                .ok_or("倍率请填写 -1000000 至 1000000 之间的整数。")?;
            if n != original {
                source["factor"] = json!(n);
            }
        }
        source
    };
    Ok(json!({"action":"start","source":source,"input":input,"read_once":true,"preview_once":true}))
}

impl Screen {
    fn send(&mut self, cx: &mut Ctx, req: Value) {
        self.sequence += 1;
        let tag = format!(
            "{}_{}",
            req["action"].as_str().unwrap_or_default(),
            self.sequence
        );
        self.error.clear();
        self.pending = Some(tag.clone());
        cx.skill(&tag, req);
    }

    fn refresh(&mut self, cx: &mut Ctx) {
        if self.pending.is_none() {
            self.send(cx, json!({"action":"list"}));
        }
    }

    fn item(&self) -> Option<&Value> {
        self.entries.iter().find(|item| key(item) == self.selected)
    }

    fn accept_catalog(&mut self, data: &Value, cx: &mut Ctx) {
        self.entries = ["items", "drafts"]
            .iter()
            .flat_map(|k| data[*k].as_array().into_iter().flatten())
            .filter(|v| !key(v).is_empty())
            .cloned()
            .collect();
        self.worker = data["worker_present"] == true;
        self.current = data["current"].as_str().unwrap_or_default().into();
        self.entries.sort_by_key(|m| {
            if m["sig"].is_string() {
                1
            } else if m["active"] != true {
                2
            } else if m["builtin"] == true {
                3
            } else {
                0
            }
        });
        if !self.selected.is_empty() && self.item().is_none() {
            self.message = "这个技能或草稿已不在当前列表里，请重新选择。".into();
            self.selected.clear();
        }
        cx.reset("pick");
    }

    fn handle(&mut self, k: &str, cx: &mut Ctx) {
        match k {
            "tasks" => cx.go("tasks", ""),
            "tools" => cx.go("tools", ""),
            "chat" => cx.go("chat", ""),
            "refresh" => self.refresh(cx),
            "pick" => {
                self.selected = cx.get("pick");
                self.message.clear();
                self.error.clear();
            }
            _ if self.pending.is_some() => (),
            "skill_file" if self.current.is_empty() && self.worker => cx.pick_file("skill_file"),
            "skill_back" => {
                self.import = None;
                self.error.clear();
            }
            "skill_validate" if self.worker && self.current.is_empty() => {
                if let Some(package) = &self.import {
                    match imported_task(package, cx) {
                        Ok(q) => self.send(cx, q),
                        Err(e) => self.error = e.into(),
                    }
                }
            }
            _ => {
                let Some(item) = self.item() else {
                    return;
                };
                let material = format!("input_{}", self.selected);
                let factor = format!("factor_{}", self.selected);
                let raw = cx.get(&material);
                match k {
                    "example" => {
                        let sample = sample(item);
                        if !raw.is_empty() && raw != sample {
                            self.error = "先保留当前输入，清空后再填示例。".into();
                        } else {
                            cx.set(&material, &sample);
                            self.error.clear();
                        }
                    }
                    "archive"
                        if item["active"] == true
                            && item["builtin"] != true
                            && self.current.is_empty() =>
                    {
                        self.send(cx, json!({"action":"archive","id":item["id"]}));
                    }
                    "run" | "rollback" if self.worker && self.current.is_empty() => {
                        match prepare(item, &raw, k == "rollback", &cx.get(&factor)) {
                            Ok(req) => self.send(cx, req),
                            Err(reason) => self.error = reason.into(),
                        }
                    }
                    _ => {
                        if let Some(preset) = k
                            .strip_prefix("preset_")
                            .and_then(|s| s.parse::<usize>().ok())
                            .and_then(|idx| item["presets"].get(idx))
                            .and_then(|v| v["value"].as_i64())
                        {
                            cx.set(&factor, &preset.to_string());
                        }
                    }
                }
            }
        }
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        ui.actions(&[
            ("tools", "返回工具"),
            ("tasks", "查看任务"),
            ("refresh", "刷新"),
        ]);
        if !self.error.is_empty() {
            ui.warn(&self.error);
        }
        if !self.message.is_empty() {
            ui.muted(&self.message);
        }
        if self.pending.is_some() {
            ui.progress("正在核对本机技能…");
            return;
        }
        if !self.current.is_empty() {
            ui.text("有一项任务正在处理或等待你决定。完成后可以继续使用这份输入。");
            ui.primary("pending", "查看进度和结果");
        } else if self.worker {
            if self.import.is_some() {
                ui.heading("验收本机工作流");
                ui.muted("先选预期用途，使用下方文字在隔离程序中测试。通过后才能选择是否安装。");
                ui.select(
                    "skill_goal",
                    "验收目标",
                    "module_checklist",
                    &[
                        ("module_checklist", "按模块整理回归清单"),
                        ("sorted_unique", "去重并排序"),
                        ("double", "整数翻倍"),
                        ("scale", "按倍率换算整数"),
                    ],
                );
                ui.input("skill_factor", "仅按倍率换算时使用", "2");
                ui.area(
                    "skill_material",
                    "测试用材料。清单每行填写一个相对路径，换算请填一个整数。",
                    "",
                    5,
                );
                ui.primary("skill_validate", "在本机独立验收");
                ui.button("skill_back", "返回技能列表");
                return;
            }
            ui.button("skill_file", "从本机导入工作流");
        }
        if self.entries.is_empty() {
            ui.muted("目前没有可用技能。");
        } else {
            let mut choices = vec![(String::new(), "选择技能或草稿".to_string())];
            for m in &self.entries {
                let suffix = if m["sig"].is_string() {
                    " · 草稿"
                } else if m["active"] != true {
                    " · 已归档"
                } else if m["builtin"] == true {
                    " · 基础操作"
                } else {
                    ""
                };
                choices.push((
                    key(m).to_owned(),
                    format!("{}{suffix}", m["name"].as_str().unwrap_or("未命名")),
                ));
            }
            let refs = choices
                .iter()
                .map(|(k, n)| (k.as_str(), n.as_str()))
                .collect::<Vec<_>>();
            ui.select("pick", "本机可用的流程", &self.selected, &refs);
        }
        let Some(item) = self.item() else {
            ui.muted("想让 Mea 学会新的处理方式，可以直接在聊天里告诉她。");
            ui.button("chat", "去聊天");
            return;
        };
        ui.heading(item["name"].as_str().unwrap_or("技能"));
        if let Some(s) = item["description"].as_str() {
            ui.text(s);
        }
        if item["suggest_archive"] == true {
            ui.muted("已超过 60 天没有使用，可以考虑归档。");
        }
        let label = match kind(item) {
            "integer" => "输入一个整数",
            "integers" => "输入一组整数，用空格、逗号或换行分隔",
            "lines" => "每行填写一项",
            "ledger" => "首行原金额，后续每行填写编号和金额，用空格分开。仅核算，不发生退款。",
            _ if item["contract"] == "module_checklist" => {
                "每行一个 Git 变更路径，仅处理粘贴的文字"
            }
            _ => "本次要处理的文本",
        };
        ui.area(&format!("input_{}", self.selected), label, "", 5);
        if !sample(item).is_empty() {
            ui.button("example", "填入示例");
        }
        if let Some(n) = item["factor"].as_i64().filter(|_| item["active"] == true) {
            ui.input(
                &format!("factor_{}", self.selected),
                "本次倍率",
                &n.to_string(),
            );
            for (i, p) in item["presets"].as_array().into_iter().flatten().enumerate() {
                if let (Some(name), Some(value)) = (p["name"].as_str(), p["value"].as_i64()) {
                    ui.button(&format!("preset_{i}"), &format!("{name} × {value}"));
                }
            }
        }
        if !self.worker {
            ui.warn("缺少本机技能运行程序，补齐后再试。");
            return;
        }
        if !self.current.is_empty() {
            return;
        }
        let run = if item["sig"].is_string() {
            "重新验收草稿"
        } else if item["active"] != true {
            "测试归档版"
        } else {
            "在本机运行"
        };
        ui.muted("只读取这次输入并预览结果。程序在后台运行，安装或替换版本由你决定。");
        ui.primary("run", run);
        if item["rollback"] == true {
            ui.button("rollback", "验收上一个版本");
        }
        if item["active"] == true && item["builtin"] != true {
            ui.button("archive", "归档这个技能");
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(arg) => {
                if !arg.is_empty() {
                    self.import = None;
                    self.selected = arg.clone();
                    cx.reset("pick");
                }
                self.refresh(cx);
            }
            Event::File(tag, path)
                if tag == "skill_file"
                    && !path.is_empty()
                    && self.pending.is_none()
                    && self.current.is_empty()
                    && self.worker =>
            {
                let result = if path.to_ascii_lowercase().ends_with(".json") {
                    read_package(path)
                } else {
                    Err("请选择 JSON 格式的技能文件。")
                };
                match result {
                    Ok(body) => {
                        self.import = Some(body);
                        self.error.clear();
                        self.message.clear();
                        cx.focus("skill_material");
                    }
                    Err(msg) => self.error = msg.into(),
                }
                cx.redraw();
            }
            Event::Action(k) => {
                if k == "pending" {
                    cx.go("tasks", "");
                } else {
                    self.handle(k, cx);
                }
                cx.redraw();
            }
            Event::Reply(tag, result) if self.pending.as_ref() == Some(tag) => {
                self.pending = None;
                match result {
                    Ok(v) if tag.starts_with("list_") => self.accept_catalog(v, cx),
                    Ok(v) if tag.starts_with("start_") && v["job_id"].is_string() => {
                        self.import = None;
                        self.current = v["job_id"].as_str().unwrap_or_default().into();
                        self.message = "已交给本机运行。".into();
                        cx.go("tasks", &json!({"job_id":self.current}).to_string());
                    }
                    Ok(v) if v["archived"].is_string() => {
                        self.message = "已归档，重新验收后可以恢复。".into();
                        self.refresh(cx);
                    }
                    _ => {
                        self.error = if tag.starts_with("list_") {
                            "暂时无法读取技能，请刷新。"
                        } else {
                            "本次未完成。请检查输入，或先在任务页处理已有任务。输入已保留。"
                        }
                        .into()
                    }
                }
                cx.redraw();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_rejects_non_disk_names_and_overlong_paths() {
        assert!(ordinary_path(r"C:\Test\清单.json"));
        for path in [
            r"\\server\share\plan.json",
            r"\\?\C:\plan.json",
            r"\\.\pipe\a",
            r"C:\NUL.json",
            r"C:\a\..\plan.json",
            r"C:\plan.json:ads",
            r"Z:\LPT2.json",
            r"Z:\t.\plan.json",
            r"C:\test//plan.json",
        ] {
            assert!(!ordinary_path(path), "{path}");
        }
        assert!(!ordinary_path(&format!("C:\\{}.json", "x".repeat(300))));
    }

    #[test]
    fn imported_manifest_cannot_choose_its_own_acceptance_criteria() {
        let mut cx = Ctx::default();
        cx.set("skill_goal", "module_checklist");
        cx.set("skill_material", "crates/meapet-core/a.rs");
        let req = imported_task(r#"{"contract":"double"}"#, &cx).unwrap();
        assert_eq!(req["source"]["contract"], "module_checklist");
        assert_eq!(req["action"], "start");
        assert!(req.get("decision").is_none());
    }

    #[test]
    fn native_skill_input_keeps_material_and_converts_typed_examples() {
        assert_eq!(parse("text", "  a\r\nb  ").unwrap(), "  a\r\nb  ");
        assert_eq!(
            parse("integers", "7 -2，0\n6").unwrap(),
            json!([7, -2, 0, 6])
        );
        assert!(parse("integers", "1,,3").is_err());
        assert!(parse("integer", "1.5").is_err());
        let item = json!({"input":"ledger","example":{"original":120,"refunds":[{"id":"R1","amount":40}]}});
        assert_eq!(parse("ledger", &sample(&item)).unwrap(), item["example"]);
    }

    #[test]
    fn native_skill_actions_never_install_during_start() {
        for (row, rollback, expected) in [
            (
                json!({"id":"s","input":"text","active":true}),
                false,
                "installed",
            ),
            (json!({"sig":"signature","example":"text"}), false, "draft"),
            (
                json!({"id":"s","input":"text","active":false}),
                false,
                "restore",
            ),
            (
                json!({"id":"s","input":"text","active":true,"rollback":true}),
                true,
                "rollback",
            ),
        ] {
            let p = prepare(&row, "abc", rollback, "").unwrap();
            assert_eq!(p["source"]["kind"], expected);
            assert_eq!(p["input"], "abc");
            assert!(p.get("decision").is_none());
        }
    }
}

//! A presentation-only tree. Grouping must never modify the routing queue.
use crate::ui::{TreeRole, Ui};
use serde_json::Value;
use std::collections::BTreeMap;

fn rows<'a>(r: &'a Value, key: &str) -> &'a [Value] {
    r[key].as_array().map_or(&[], Vec::as_slice)
}

fn field<'a>(r: &'a Value, key: &str) -> &'a str {
    r[key].as_str().unwrap_or("").trim()
}

fn host(p: &Value) -> &str {
    let short = field(p, "host");
    if !short.is_empty() {
        return short;
    }
    field(p, "api_base")
        .split_once("://")
        .and_then(|(_, tail)| tail.split(['/', '?', '#']).next())
        .filter(|h| !h.contains('@'))
        .unwrap_or("")
}

fn label(p: &Value) -> String {
    match (field(p, "name"), host(p)) {
        ("", "") => "自定义服务".into(),
        ("", h) => h.to_owned(),
        (name, h) if h == name || h.is_empty() => name.into(),
        (name, h) => format!("{name} · {h}"),
    }
}

/// Titles are for display only. Two accounts may even have identical names
/// and URLs. The ordinal is cosmetic; all events use the original IDs.
pub fn caption(r: &Value, p: &Value) -> String {
    let title = label(p);
    let mut matches = rows(r, "providers")
        .iter()
        .filter(|q| label(q) == title)
        .peekable();
    let order = matches
        .by_ref()
        .position(|q| q["id"] == p["id"])
        .unwrap_or_default();
    if order > 0 || matches.peek().is_some() {
        format!("{title} · 账户 {}", order + 1)
    } else {
        title
    }
}

pub fn path(r: &Value, m: &Value) -> String {
    let model = field(m, "model");
    let model = if model.is_empty() {
        "未填写模型名"
    } else {
        model
    };
    let service = rows(r, "providers")
        .iter()
        .find(|p| p["id"] == m["provider_id"] && !field(p, "id").is_empty())
        .map(|p| caption(r, p))
        .unwrap_or_else(|| {
            let inherited = field(m, "provider");
            if inherited.is_empty() {
                "未绑定提供商".into()
            } else {
                inherited.to_owned()
            }
        });
    format!("{service} › {model}")
}

pub struct Group<'a> {
    pub id: &'a str,
    pub title: String,
    pub models: Vec<&'a Value>,
    pub open: bool,
}

#[derive(Default)]
pub struct Tree {
    expanded: BTreeMap<String, bool>,
}
impl Tree {
    pub fn fold(&mut self, key: &str) -> bool {
        if let Some(id) = key.strip_prefix("branch.open.") {
            self.expanded.insert(id.into(), true);
        } else if let Some(id) = key.strip_prefix("branch.close.") {
            self.expanded.insert(id.into(), false);
        } else {
            return false;
        }
        true
    }

    pub fn reveal(&mut self, id: &str) {
        self.expanded.insert(id.to_string(), true);
    }

    pub fn groups<'a>(
        &self,
        r: &'a Value,
        current: &str,
        include_empty: bool,
        keep: impl Fn(&Value) -> bool,
    ) -> Vec<Group<'a>> {
        let mut groups = Vec::new();
        let mut positions = BTreeMap::new();
        for p in rows(r, "providers") {
            let id = field(p, "id");
            if !id.is_empty() {
                positions.insert(id, groups.len());
                groups.push(Group {
                    id,
                    title: caption(r, p),
                    models: Vec::new(),
                    open: false,
                });
            }
        }
        for m in rows(r, "models").iter().filter(|m| keep(m)) {
            let slot = match positions.get(field(m, "provider_id")) {
                Some(&index) => index,
                None => *positions.entry("").or_insert_with(|| {
                    let next = groups.len();
                    groups.push(Group {
                        id: "",
                        title: "未绑定提供商".into(),
                        models: Vec::new(),
                        open: false,
                    });
                    next
                }),
            };
            groups[slot].models.push(m);
        }
        if !include_empty {
            groups.retain(|g| !g.models.is_empty());
        }
        let default = groups
            .iter()
            .position(|g| g.contains(current))
            .or_else(|| groups.iter().position(|g| !g.models.is_empty()));
        for (i, g) in groups.iter_mut().enumerate() {
            g.open = self
                .expanded
                .get(g.id)
                .copied()
                .unwrap_or(Some(i) == default);
        }
        groups
    }

    pub fn picker(
        &self,
        ui: &mut Ui,
        r: &Value,
        selected: &str,
        hint: &str,
        keep: impl Fn(&Value) -> bool,
    ) {
        let groups = self.groups(
            r,
            if selected.is_empty() { hint } else { selected },
            false,
            keep,
        );
        ui.tree_entry(
            "choose.auto",
            TreeRole::Automatic(selected.is_empty()),
            "按策略自动选择",
            "",
            if selected.is_empty() { "已选" } else { "" },
            &[],
        );
        if groups.is_empty() {
            ui.muted("还没有可选的文字模型。");
        }
        for group in groups {
            let current = group.contains(selected);
            let count = group.models.len();
            let status = if !group.open && current {
                format!("已选 · {count} 个")
            } else {
                format!("{count} 个")
            };
            ui.tree_entry(
                &group.key(),
                TreeRole::Provider(group.open),
                &group.title,
                "",
                &status,
                &[],
            );
            if group.open {
                for m in group.models {
                    let id = field(m, "id");
                    let chosen = id == selected;
                    ui.tree_entry(
                        &format!("choose.model.{id}"),
                        TreeRole::Model(chosen),
                        field(m, "model"),
                        "",
                        if chosen { "已选" } else { "" },
                        &[],
                    );
                }
            }
        }
    }
}

impl Group<'_> {
    pub fn contains(&self, id: &str) -> bool {
        !id.is_empty() && self.models.iter().any(|m| m["id"] == id)
    }

    pub fn key(&self) -> String {
        let action = if self.open { "close" } else { "open" };
        format!("branch.{action}.{}", self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_ids_separate_accounts_preserve_order_and_keep_legacy_rows() {
        let r = json!({
            "providers":[
                {"id":"first","name":"同名","api_base":"https://example.invalid/v1"},
                {"id":"other","name":"同名","host":"example.invalid"},
                {"id":"empty","name":"空白"}
            ],
            "models":[
                {"id":"b","provider_id":"other","model":"共享"},
                {"id":"a1","provider_id":"first","model":"共享"},
                {"id":"legacy","model":"旧档"},
                {"id":"a2","provider_id":"first","model":"另一个"},
                {"id":"lost","provider_id":"gone","model":"找不到旧服务"}
            ]
        });
        let before = r.clone();
        let mut tree = Tree::default();
        let groups = tree.groups(&r, "b", true, |_| true);
        assert_eq!(groups.len(), 4);
        assert!(groups[0].title.ends_with("账户 1") && groups[1].title.ends_with("账户 2"));
        assert!(!groups[0].open && groups[1].open);
        assert_eq!(groups[0].models[1]["id"], "a2");
        assert!(groups[2].models.is_empty());
        assert!(groups[3].contains("lost") && groups[3].contains("legacy"));
        assert!(tree.fold(&groups[1].key()));
        assert!(tree.fold(&groups[3].key()));
        let picker = tree.groups(&r, "b", false, |_| true);
        assert_eq!(picker.len(), 3);
        assert!(!picker[1].open && picker[2].open);
        assert!(Tree::default().groups(&r, "", false, |m| m["id"] == "a1")[0].open);
        assert_eq!(before, r);
    }
}

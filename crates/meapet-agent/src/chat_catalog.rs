//! Enabled API 3 rules may *prepare* requests. Installation, executable access,
//! material review, automation and execution retain their own boundaries.
use super::{
    aliases, nonce, valid_id, Access, Destination, Gate, Goal, HandoffScope, Scope, State,
    TaskService,
};
use crate::discovery::Harness;
use serde_json::{json, Value};

pub(super) fn label(id: &str) -> &str {
    Harness::named(id)
        .filter(|h| h.id == id)
        .map_or(id, |h| h.label)
}

pub(super) fn listing(choices: &std::collections::BTreeMap<String, Access>) -> String {
    let names = choices
        .keys()
        .map(|id| label(id))
        .collect::<Vec<_>>()
        .join("、");
    format!("聊天可选的工具有 {names}。本次只查看清单，未检查登录或启动程序。")
}

pub(crate) fn supports_handoff(id: &str, sha: &str) -> bool {
    cfg!(windows)
        && matches!(id, "claude-code" | "deepseek" | "hermes")
        && Harness::named(id).is_some_and(|h| h.digest() == sha)
}

impl Access {
    pub(super) fn allows(&self, goal: Goal) -> bool {
        match goal {
            Goal::Skill(_) => self.propose,
            Goal::Consult(p) => self.consult.contains(&p),
            Goal::Status => true,
        }
    }
}

impl State {
    // A choice card is private to the panel. Showing or dismissing it does
    // not spend the one-shot grants on unselected adapters.
    pub(super) fn spend_once(&mut self, id: &str) {
        if self.access.get(id).is_some_and(|a| a.scope == Scope::Once) {
            self.access.remove(id);
            self.spent.insert(id.to_owned());
            self.version = self.version.wrapping_add(1);
            self.permissions.note(id, "once_used");
        }
    }

    pub(super) fn unavailable(&self, id: Option<&str>, goal: Goal) -> String {
        let where_to = "插件 → 聊天权限";
        let why = if let Some(id) = id {
            let name = label(id);
            match self.catalog.get(id) {
                None => format!("{name} 还没有接入。请在「插件」添加并启用连接器。"),
                Some(item) if !item.enabled => {
                    format!("{name} 未启用。请在「插件」审核该版本的参数后启用。")
                }
                Some(item) if item.muted && !self.access.contains_key(id) => {
                    format!("{name} 的聊天开关已关闭。需要时可到「{where_to}」重新打开。")
                }
                _ if self.spent.contains(id) => {
                    format!("{name} 的单次使用已结束。可在「{where_to}」重新打开。")
                }
                _ if self.access.get(id).is_some_and(|a| !a.allows(goal)) => {
                    format!("{name} 未开放这项用途。请改用支持该用途的连接器。")
                }
                _ => format!(
                    "{name} 的规则校验或本机程序绑定不可用。请在「{where_to}」核对版本和绑定。"
                ),
            }
        } else if self.catalog.is_empty() {
            "还没有接入 CLI。可在「插件」添加并启用一个连接器。".into()
        } else if self.catalog.values().all(|v| !v.enabled) {
            "已接入的 CLI 均未启用。请在「插件」审核并启用需要的一个。".into()
        } else if self.catalog.values().filter(|v| v.enabled).all(|v| v.muted) {
            format!("可用 CLI 的聊天开关已全部关闭。请在「{where_to}」打开需要的一个。")
        } else if self.access.is_empty() {
            format!("当前连接器没有通过校验或单次使用已结束，请在「{where_to}」检查。")
        } else if matches!(goal, Goal::Consult(_)) {
            format!("已开启的工具不支持这项咨询，或缺少独立会话绑定。请在「{where_to}」查看支持的用途。")
        } else {
            format!("当前工具无法准备这项提议。请在「{where_to}」核对用途和程序绑定。")
        };
        format!("{why} 未启动程序或发送任务。")
    }
}

impl TaskService {
    // Resolve each new version through the same digest and manifest checks as
    // normal execution. Never synthesize a permission from a panel-supplied list.
    // The same registry/digest and muted flags that govern a chat offer.
    // Discovery only, with no login probe or CLI process.
    pub(crate) fn connector_summary(&self) -> Result<Value, String> {
        let mut state = self.chat.lock().unwrap();
        self.sync_chat_registry(&mut state)?;
        let selectable = state
            .catalog
            .iter()
            .filter(|(id, row)| {
                row.enabled
                    && !row.muted
                    && state
                        .access
                        .get(*id)
                        .is_some_and(|a| a.sha256 == row.sha256)
                    && (self.resolve)(&self.data, id).is_ok_and(|(_, sha)| sha == row.sha256)
            })
            .count();
        Ok(json!({"installed":state.catalog.len(),"selectable":selectable}))
    }

    pub(crate) fn sync_chat_registry(&self, state: &mut State) -> Result<(), String> {
        let Some(registry) = self.chat_registry else {
            return Ok(());
        };
        let inventory = (registry.list)(&self.data)?;
        let changed: Vec<_> = state
            .catalog
            .iter()
            .filter(|(id, row)| inventory.get(*id) != Some(*row))
            .map(|(id, _)| id.clone())
            .collect();
        for id in changed {
            self.forget(state, &id);
            state.spent.remove(&id);
        }
        state.catalog = inventory;
        for (id, row) in &state.catalog {
            if !row.enabled
                || row.muted
                || !valid_id(id)
                || state.access.contains_key(id)
                || state.spent.contains(id)
            {
                continue;
            }
            let Ok((spec, sha)) = (self.resolve)(&self.data, id) else {
                continue;
            };
            if sha != row.sha256 {
                continue;
            }
            let Ok(aliases) = aliases(id, &spec) else {
                continue;
            };
            state.access.insert(
                id.clone(),
                Access {
                    sha256: sha,
                    scope: Scope::Enabled,
                    propose: true,
                    consult: spec.consult.map(|c| c.purposes).unwrap_or_default(),
                    aliases,
                },
            );
            state.version = state.version.wrapping_add(1);
        }
        Ok(())
    }

    pub(super) fn switch_chat_tool(
        &self,
        state: &mut State,
        id: &str,
        sha: &str,
        enabled: bool,
    ) -> Result<Value, String> {
        let registry = self.chat_registry.ok_or("此宿主没有聊天工具清单")?;
        if !valid_id(id) || sha.len() != 64 {
            return Err("请刷新工具清单".into());
        }
        if enabled {
            let (spec, actual) = (self.resolve)(&self.data, id)?;
            if actual != sha {
                return Err("连接器版本已变更，请刷新".into());
            }
            aliases(id, &spec)?;
        }
        (registry.switch)(&self.data, id, sha, enabled)?;
        // A changed registry row is invalidated by sync. Also clear transient
        // legacy overrides when the persisted value already matched.
        if state.catalog.get(id).is_some_and(|r| r.muted != enabled)
            && (state
                .access
                .get(id)
                .is_some_and(|a| a.scope != Scope::Enabled)
                || state.spent.contains(id))
        {
            self.forget(state, id);
            state.spent.remove(id);
        }
        self.sync_chat_registry(state)?;
        if enabled && !state.access.get(id).is_some_and(|a| a.sha256 == sha) {
            return Err("连接器已变更，请刷新后核对。".into());
        }
        state.permissions.note(
            id,
            if enabled {
                "chat_enabled"
            } else {
                "chat_disabled"
            },
        );
        Ok(json!({"id":id,"enabled":enabled,"can_execute":false}))
    }

    pub(super) fn select_chat_tool(
        &self,
        state: &mut State,
        token: &str,
        id: &str,
    ) -> Result<Value, String> {
        self.sync_chat_registry(state)?;
        let p = state
            .reviewable()
            .filter(|p| p.token == token)
            .ok_or("本轮选择已过期或某项已关闭，请重新发起")?;
        let Destination::Pick {
            choices,
            goal,
            handoff,
        } = &p.route
        else {
            return Err("本轮无需选择".into());
        };
        let a = choices
            .get(id)
            .filter(|a| a.allows(*goal))
            .ok_or("请选择本轮列出的工具")?;
        let (spec, digest) = (self.resolve)(&self.data, id)?;
        if digest != a.sha256 {
            return Err("连接器版本已变化，未派发".into());
        }
        let mode = self.permission_mode(id, &spec, *goal)?;
        let gate = if *goal == Goal::Status {
            if matches!(handoff, HandoffScope::Blocked)
                || !Harness::named(id)
                    .is_some_and(|h| h.id == id && h.supports_connection() && h.digest() == digest)
            {
                return Err("该工具无法在本轮检查连接。未启动程序。".into());
            }
            Gate::Connect
        } else {
            Gate::Granted
        };
        let dest = Destination::Adapter {
            adapter: id.into(),
            digest,
            goal: *goal,
            mode,
            gate,
            handoff: handoff.clone(),
        };
        let p = state.proposal.as_mut().unwrap();
        p.token = nonce()?;
        p.route = dest;
        if gate == Gate::Granted {
            state.spend_once(id);
        }
        state.permissions.note(id, "chosen");
        Ok(json!({"state":"selected","id":id,"can_execute":false,"external_submitted":false}))
    }
}

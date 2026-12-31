//! Passive inventory for shipped manual adapters. Presence
//! is never interpreted as permission, an ACP handshake or a signed-in account.
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

// Only the vendor-specific safety boundaries need a host entry. Generic
// API 3 adapters still require no Rust code, registry entry or executable.
#[derive(Clone, Copy)]
pub(crate) struct Harness {
    pub id: &'static str,
    pub label: &'static str,
    pub cmd: &'static str,
    pub sample: &'static str,
}

pub(crate) const SHIPPED: &[Harness] = &[
    Harness {
        id: "codex",
        label: "Codex CLI",
        cmd: "codex",
        sample: include_str!("../../../cli-adapters/codex.json"),
    },
    Harness {
        id: "claude-code",
        label: "Claude Code",
        cmd: "claude",
        sample: include_str!("../../../cli-adapters/claude.json"),
    },
    Harness {
        id: "kimi-cli",
        label: "Kimi CLI",
        cmd: "kimi",
        sample: include_str!("../../../cli-adapters/kimi.json"),
    },
    Harness {
        id: "workbuddy",
        label: "WorkBuddy",
        cmd: "workbuddy",
        sample: include_str!("../../../cli-adapters/workbuddy.json"),
    },
    Harness {
        id: "hermes",
        label: "Hermes",
        cmd: "hermes",
        sample: include_str!("../../../cli-adapters/hermes.json"),
    },
    Harness {
        id: "antigravity",
        label: "Antigravity",
        cmd: "agy",
        sample: include_str!("../../../cli-adapters/antigravity.json"),
    },
    Harness {
        id: "deepseek",
        label: "DeepSeek Harness",
        cmd: "dsh",
        sample: include_str!("../../../cli-adapters/deepseek.json"),
    },
];

// Never install, suggest or probe retired providers. Keep the original manual
// argument restrictions for users who already have this API 3 manifest.
pub(crate) const VALIDATION_ONLY: &[Harness] = &[Harness {
    id: "gemini-cli",
    label: "",
    cmd: "gemini",
    sample: include_str!("../compat/gemini-cli.json"),
}];

/// A passive catalogue of shipped rules. No PATH access, no probe, no grants.
pub(crate) fn templates() -> Vec<Value> {
    SHIPPED
        .iter()
        .map(|h| {
            json!({
                "id": h.id, "label": h.label, "command": h.cmd, "sha256":h.digest(),
                "supports_handoff": crate::chat_tools::supports_handoff(h.id,&h.digest()),
                "supports_connection_check": h.supports_connection()
            })
        })
        .collect()
}

impl<'de> Deserialize<'de> for Harness {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        let name = String::deserialize(input)?;
        Self::named(&name).ok_or_else(|| serde::de::Error::custom("unknown Harness"))
    }
}

impl Harness {
    pub(crate) fn named(name: &str) -> Option<Self> {
        let name = if name == "claudecode" {
            "claude-code"
        } else {
            name
        };
        SHIPPED
            .iter()
            .copied()
            .find(|h| h.id == name || h.cmd == name)
    }

    fn installed_bundle(self, local: &Path) -> bool {
        match self.id {
            "claude-code" => claude_binary(local).is_some(),
            "deepseek" => local.join("Programs/DeepSeek Harness/resources/app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js").is_file(),
            "antigravity" => local.join("agy/bin/agy.exe").is_file(),
            "hermes" => local.join("Microsoft/WindowsApps/hermes.exe").is_file(),
            "workbuddy" => {
                let root=local.join("Programs/WorkBuddy/versions");
                let Ok(entries)=root.read_dir() else{return false};
                entries.take(40).flatten().any(|entry|{
                    let name=entry.file_name();
                    let name=name.to_string_lossy();
                    name.starts_with(|c:char|c.is_ascii_digit())
                        && name.len()<=64 && entry.file_type().is_ok_and(|t|t.is_dir())
                        && entry.path().join("resources/app.asar.unpacked/cli/dist/codebuddy-lite-wb.mjs").is_file()
                })
            }
            _ => false,
        }
    }

    pub(crate) fn detected(self) -> bool {
        let cmd = self.cmd;
        let local = if cfg!(windows) {
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        } else {
            None
        };
        let bundled = local
            .as_deref()
            .is_some_and(|d| local_path(d) && self.installed_bundle(d));
        bundled
            || std::env::var_os("PATH").is_some_and(|s| {
                std::env::split_paths(&s)
                    .take(128)
                    .filter(|d| local_path(d))
                    .any(|d| {
                        d.join(format!("{cmd}{}", std::env::consts::EXE_SUFFIX))
                            .is_file()
                    })
            })
    }

    pub(crate) fn digest(self) -> String {
        format!("{:x}", Sha256::digest(self.sample.as_bytes()))
    }

    /// Embedded rules are passive. Reviewing them does not discover programs.
    pub(crate) fn template(self) -> Option<Value> {
        let raw: Value = serde_json::from_str(self.sample).ok()?;
        let spec: crate::cli::CliSpec = serde_json::from_value(raw["cli"].clone()).ok()?;
        spec.validate().ok()?;
        if raw["api"] != 3 || raw["id"] != self.id || spec.is_offline() {
            return None;
        }
        Some(
            json!({"id":self.id,"version":raw["version"],"sha256":self.digest(),
            "rules":spec.preview(),"enabled_on_install":false}),
        )
    }

    pub(crate) fn supports_connection(self) -> bool {
        cfg!(windows)
            && matches!(
                self.id,
                "hermes" | "deepseek" | "workbuddy" | "antigravity" | "claude-code"
            )
    }

    pub(crate) fn inspect(self) -> Value {
        json!({"id":self.id,"mode":"manual","state":if self.detected(){"detected"}else{"not_found"},
            "handshake":"unchecked","session":"unchecked","billing":"unknown",
            "supports_connection_check":self.supports_connection(),
            "template":self.template(),
            "can_execute":false,"external_submitted":false})
    }
}

/// Native Claude Code only. Ignore shell shims, npx, and arbitrary PATH entries.
pub(crate) fn claude_binary(local: &Path) -> Option<PathBuf> {
    let packaged = "node_modules/@anthropic-ai/claude-code/bin/claude.exe";
    [
        Some(local.join("Programs/nodejs").join(packaged)),
        std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".local/bin/claude.exe")),
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("npm").join(packaged)),
    ]
    .into_iter()
    .flatten()
    .find(|p| local_path(p) && p.is_file())
}

/// Do not resolve relative search entries or UNC/network device paths.
pub(crate) fn local_path(p: &Path) -> bool {
    if !p.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(p.components().next(),Some(Component::Prefix(c)) if matches!(c.kind(),Prefix::Disk(_)))
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_manual_manifest_is_validation_only() {
        let old = VALIDATION_ONLY[0];
        assert!(Harness::named(old.cmd).is_none());
        assert!(crate::cli::shipped_template(old.id).is_none());
        let value: Value = serde_json::from_str(old.sample).unwrap();
        let mut rules = value["cli"].clone();
        let check = |v: &Value| {
            serde_json::from_value::<crate::cli::CliSpec>(v.clone())
                .unwrap()
                .validate()
        };
        assert!(check(&rules).is_ok());
        rules["mode"] = json!("offline");
        assert!(check(&rules).is_err());
        rules["mode"] = json!("manual");
        rules["launch"][0] = json!("--other");
        assert!(check(&rules).is_err());
    }
    #[test]
    fn no_arbitrary_command_or_path_and_no_simulated_connection() {
        assert!(serde_json::from_str::<Harness>(r#""any.exe""#).is_err());
        assert!(!local_path(Path::new("../bin")));
        #[cfg(windows)]
        assert!(!local_path(Path::new(r"\\example.invalid\share")));
        for h in SHIPPED {
            let value: Value = serde_json::from_str(h.sample).unwrap();
            let spec: crate::cli::CliSpec = serde_json::from_value(value["cli"].clone()).unwrap();
            assert_eq!(value["id"], h.id);
            assert_eq!(spec.detect, [h.cmd]);
            assert!(!spec.is_offline());
            spec.validate().unwrap();
            let mut bad = value["cli"].clone();
            bad["mode"] = json!("offline");
            assert!(serde_json::from_value::<crate::cli::CliSpec>(bad)
                .unwrap()
                .validate()
                .is_err());
            let r = h.inspect();
            assert_eq!(r["template"]["enabled_on_install"], false);
            assert_eq!(r["template"]["rules"]["mode"], "manual");
            assert_eq!(r["template"]["sha256"], h.digest());
            assert_eq!(r["handshake"], "unchecked");
            assert_eq!(r["can_execute"], false);
            assert_eq!(r["external_submitted"], false);
            assert!(!r.to_string().contains('\\'));
        }
    }
}

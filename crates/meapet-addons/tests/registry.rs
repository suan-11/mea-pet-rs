use meapet_addons::{reaction, Registry};
use std::{fs, path::PathBuf};

const ONE: &[u8] = include_bytes!("../../../examples/plugins/greeting-1.json");
const TWO: &[u8] = include_bytes!("../../../examples/plugins/greeting-2.json");

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mea-reg-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn shipped_cli_install_pins_exact_bytes_never_overwrites_and_auto_enables() {
    use sha2::{Digest, Sha256};
    let root = Temp::new("shipped");
    let mut reg = Registry::open(&root.0).unwrap();
    let template = include_str!("../../../cli-adapters/deepseek.json");
    let digest = format!("{:x}", Sha256::digest(template));
    assert!(reg.install_cli_template("dsh", &digest).is_err());
    assert!(reg
        .install_cli_template("deepseek", &"0".repeat(64))
        .is_err());
    assert!(reg.install_cli_template("workbuddy", &digest).is_err());
    assert!(reg.list().unwrap().is_empty());
    reg.install_cli_template("deepseek", &digest).unwrap();
    assert!(meapet_addons::active_cli(&root.0, "deepseek").is_ok());
    assert!(reg.list().unwrap()[0].enabled);
    // approve_cli stays compatible and still enforces SHA-256 matching.
    reg.approve_cli("deepseek", &digest).unwrap();
    let mut newer: serde_json::Value = serde_json::from_str(template).unwrap();
    newer["version"] = serde_json::json!("2.0.0");
    reg.apply(newer.to_string().as_bytes(), Some("deepseek"), None)
        .unwrap();
    assert!(reg.install_cli_template("deepseek", &digest).is_err());
    let items = reg.list().unwrap();
    assert_eq!(items[0].version, "2.0.0");
    assert!(items[0].enabled);
    assert!(reg.approve_cli("deepseek", &digest).is_err());
}

#[test]
fn invalid_updates_are_atomic_and_disable_survives_upgrade() {
    let root = Temp::new("update");
    let mut reg = Registry::open(&root.0).unwrap();
    reg.apply(ONE, None, None).unwrap();
    assert!(reg.apply(TWO, None, None).is_err());
    assert!(reg.apply(TWO, Some("other"), None).is_err());
    assert!(reg
        .apply(TWO, Some("greeting"), Some(&"0".repeat(64)))
        .is_err());
    assert!(reg.apply(ONE, Some("greeting"), None).is_err());
    assert!(reg.rollback("greeting").is_err());
    assert_eq!(reaction(&root.0, "upper", 0).unwrap().text, "欢迎回来！");
    reg.set_enabled("greeting", false).unwrap();
    reg.apply(TWO, Some("greeting"), None).unwrap();
    assert!(reaction(&root.0, "upper", 0).is_none());
    assert!(reg.apply(ONE, Some("greeting"), None).is_err());
    let p = reg.list().unwrap().pop().unwrap();
    assert_eq!(p.previous.as_deref(), Some("1.0.0"));
    assert_eq!(p.version, "1.1.0");
    reg.rollback("greeting").unwrap();
    assert!(!reg.list().unwrap()[0].enabled);
    reg.remove("greeting").unwrap();
    assert!(reg.list().unwrap().is_empty());
}

#[tokio::test]
async fn reject_remote_without_digest_and_unsupported_packages() {
    let root = Temp::new("invalid");
    let mut reg = Registry::open(&root.0).unwrap();
    assert!(reg
        .import("https://example.invalid/test", None, None)
        .await
        .unwrap_err()
        .to_string()
        .contains("SHA-256"));
    for (from, to) in [
        ("greeting", "../greeting"),
        ("upper", "unknown"),
        ("1.0.0", "1.0"),
        ("\"api\": 1", "\"api\": 2"),
        ("\"api\": 1", "\"api\": 1,\"exec\":\"test\""),
    ] {
        let raw = std::str::from_utf8(ONE).unwrap().replace(from, to);
        assert!(reg.apply(raw.as_bytes(), None, None).is_err());
    }
    assert!(reg.apply(&vec![b' '; 65537], None, None).is_err());
    assert!(reg.list().unwrap().is_empty());
}

#[test]
fn reviewed_update_is_pinned_and_does_not_change_user_preferences() {
    let root = Temp::new("review");
    let dir = root.0.join("addons/updates");
    fs::create_dir_all(&dir).unwrap();
    let mut reg = Registry::open(&root.0).unwrap();
    reg.apply(ONE, None, None).unwrap();
    reg.set_preferred("greeting", true).unwrap();
    reg.set_enabled("greeting", false).unwrap();
    let file = dir.join("greeting.json");
    fs::write(&file, TWO).unwrap();
    let candidate = reg
        .check_updates()
        .unwrap()
        .pop()
        .unwrap()
        .candidate
        .unwrap();
    assert_eq!(candidate.version, "1.1.0");
    assert_eq!(candidate.reactions, 2);
    fs::write(&file, [TWO, b" "].concat()).unwrap();
    assert!(reg.apply_update("greeting", &candidate.sha256).is_err());
    assert_eq!(reg.list().unwrap()[0].version, "1.0.0");
    fs::write(&file, TWO).unwrap();
    reg.apply_update("greeting", &candidate.sha256).unwrap();
    assert!(reg.check_updates().unwrap().is_empty());
    let state = reg.list().unwrap().pop().unwrap();
    assert!(state.preferred && !state.enabled);
    reg.rollback("greeting").unwrap();
    assert!(reg.list().unwrap()[0].preferred);
    reg.remove("greeting").unwrap();
    reg.apply(ONE, None, None).unwrap();
    assert!(!reg.list().unwrap()[0].preferred);
    assert!(file.exists());
}

#[test]
fn bad_update_does_not_block_other_plugins_or_destroy_working_version() {
    let root = Temp::new("isolate");
    let dir = root.0.join("addons/updates");
    fs::create_dir_all(&dir).unwrap();
    let mut reg = Registry::open(&root.0).unwrap();
    reg.apply(ONE, None, None).unwrap();
    let other = std::str::from_utf8(ONE)
        .unwrap()
        .replace("greeting", "other");
    reg.apply(other.as_bytes(), None, None).unwrap();
    fs::write(dir.join("other.json"), TWO).unwrap();
    fs::write(dir.join("greeting.json"), TWO).unwrap();
    let checks = reg.check_updates().unwrap();
    assert_eq!(checks.len(), 2);
    assert!(checks[0].candidate.is_some());
    assert!(checks[1].error.is_some());
    assert!(reg.apply_update("../greeting", "").is_err());
    reg.apply(TWO, Some("greeting"), None).unwrap();
    let conn = rusqlite::Connection::open(root.0.join("addons/plugins.db")).unwrap();
    conn.execute("UPDATE plugins SET prev_sha='invalid'", [])
        .unwrap();
    assert!(reg.rollback("greeting").is_err());
    assert_eq!(reg.list().unwrap()[0].version, "1.1.0");
}

#[test]
fn profiles_validate_kind_and_switch_only_their_own_slot() {
    let root = Temp::new("profiles");
    let mut reg = Registry::open(&root.0).unwrap();
    reg.apply(ONE, None, None).unwrap();
    let voice = include_str!("../../../examples/plugins/voice.json");
    reg.apply(voice.as_bytes(), None, None).unwrap();
    let second = voice.replace("mea-voice", "second").replace("1.05", "1.2");
    reg.apply(second.as_bytes(), None, None).unwrap();
    assert_eq!(
        meapet_addons::Profiles::load(&root.0).voice.unwrap().speed,
        Some(1.05)
    );
    reg.set_enabled("second", true).unwrap();
    assert_eq!(
        meapet_addons::Profiles::load(&root.0).voice.unwrap().speed,
        Some(1.2)
    );
    assert!(reaction(&root.0, "upper", 0).is_some());
    // Original API 2 packages still load. Only chat and pet are used by the runtime.
    reg.apply(br#"{"api":2,"id":"daily-care","version":"1.0.0","profile":{"growth":{"chat":2,"pet":1,"care":9}}}"#, None, None).unwrap();
    let legacy = meapet_addons::Profiles::load(&root.0).growth.unwrap();
    assert_eq!((legacy.chat, legacy.pet), (2, 1));
    let swap =
        include_str!("../../../examples/plugins/growth-2.json").replace("affection", "second");
    assert!(reg.apply(swap.as_bytes(), Some("second"), None).is_err());
    for profile in [
        r#"{"live2d":"../outside"}"#,
        r#"{"growth":{"care":11,"chat":0,"pet":0}}"#,
        r#"{"growth":{"chat":11,"pet":0}}"#,
        r#"{"growth":{"chat":0,"pet":11}}"#,
        r#"{"voice":{"engine":"mimo"}}"#,
        r#"{"voice":{"engine":"gpt_sovits","pack":"../secret"}}"#,
        r#"{"model":"x","live2d":"y"}"#,
        r#"{"model":"x","api_key":"oops"}"#,
    ] {
        let raw = format!(r#"{{"api":2,"id":"bad","version":"1.0.0","profile":{profile}}}"#);
        assert!(reg.apply(raw.as_bytes(), None, None).is_err());
    }
}

#[test]
fn corrupted_content_is_not_displayed() {
    let root = Temp::new("corrupt");
    Registry::open(&root.0)
        .unwrap()
        .apply(ONE, None, None)
        .unwrap();
    let conn = rusqlite::Connection::open(root.0.join("addons/plugins.db")).unwrap();
    conn.execute("UPDATE plugins SET sha='invalid'", [])
        .unwrap();
    assert!(reaction(&root.0, "upper", 0).is_none());
}

#[test]
fn local_appearance_allows_bom_and_local_relative_files_but_no_escape() {
    use meapet_addons::Appearance;
    let base = Temp::new("local-sprite");
    let dir = base.0.join("临时 模型");
    fs::create_dir(&dir).unwrap();
    let descriptor = dir.join("模型.model3.json");
    fs::write(dir.join("test.moc3"), b"not a real model").unwrap();
    fs::write(dir.join("test.png"), b"not a real texture").unwrap();
    fs::write(base.0.join("escape.png"), b"outside").unwrap();
    let check = |name: &str| {
        let refs = serde_json::json!({"FileReferences":{"Moc":"./test.moc3","Textures":[name]}});
        fs::write(&descriptor, format!("\u{feff}{refs}")).unwrap();
        Appearance::check_local(&descriptor, true)
    };
    assert_eq!(check("./test.png"), Ok(()));
    for name in [
        "../escape.png",
        "./../escape.png",
        "test.png:ads",
        "test.png\0",
        "https://a.invalid/x.png",
        "missing.png",
    ] {
        assert!(check(name).is_err());
    }
    assert!(Appearance::check_local(&descriptor, false).is_err());
    assert!(Appearance::check_local(std::path::Path::new("test.png"), false).is_err());
}

#[test]
fn explicit_appearance_install_replaces_active_appearance_and_removal_restores_placeholder() {
    use meapet_addons::Profiles;
    let base = Temp::new("appearance");
    let data = &base.0;
    fs::create_dir_all(data.join("sprites")).unwrap();
    fs::write(data.join("sprites/legacy.webp"), b"legacy").unwrap();
    let read = || Profiles::load(data).appearance(data);
    assert_eq!(read().sprite, None);
    let mut db = Registry::open(data).unwrap();
    let dir = data.join("addons/appearances/my-avatar");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("sprite.png"), b"local-only").unwrap();
    assert_eq!(read().sprite, None);
    db.apply(
        include_bytes!("../../../examples/plugins/sprite.json"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(read().sprite, Some(dir.join("sprite.png")));
    db.apply(
        include_bytes!("../../../examples/plugins/live2d.json"),
        None,
        None,
    )
    .unwrap();
    assert_eq!(db.list().unwrap().iter().filter(|p| p.enabled).count(), 1);
    assert_eq!(
        db.list()
            .unwrap()
            .into_iter()
            .find(|p| p.enabled)
            .unwrap()
            .id,
        "local-live-model"
    );
    fs::write(
        dir.join("model.model3.json"),
        r#"{"FileReferences":{"Moc":"../other/file.moc3"}}"#,
    )
    .unwrap();
    assert_eq!(read().model, None);
    fs::write(dir.join("local.moc3"), b"synthetic").unwrap();
    fs::write(
        dir.join("model.model3.json"),
        r#"{"FileReferences":{"Moc":"local.moc3"}}"#,
    )
    .unwrap();
    assert!(read().model.is_some());
    db.set_enabled("local-sprite", true).unwrap();
    assert_eq!(read().model, None);
    db.remove("local-sprite").unwrap();
    assert_eq!(read().sprite, None);
    assert!(dir.join("sprite.png").exists());
    assert!(db
        .apply(
            br#"{"api":2,"id":"bad","version":"1.0.0","profile":{"sprite":"../legacy"}}"#,
            None,
            None
        )
        .is_err());
}

#[test]
fn migrate_single_cli_database_and_approve_routes_independently() {
    let root = Temp::new("cli_upgrade");
    let mut reg = Registry::open(&root.0).unwrap();
    let first = include_bytes!("../../../cli-adapters/codex.json");
    let second = include_str!("../../../cli-adapters/claude.json");
    reg.apply(first, None, None).unwrap();
    let digest = reg.list().unwrap()[0].sha256.clone();
    reg.approve_cli("codex", &digest).unwrap();
    drop(reg);
    let db = rusqlite::Connection::open(root.0.join("addons/plugins.db")).unwrap();
    db.execute_batch("DROP INDEX active_profile_v2;
        CREATE UNIQUE INDEX active_profile ON plugins(kind) WHERE enabled=1 AND kind!='interaction';").unwrap();
    drop(db);
    let mut reg = Registry::open(&root.0).unwrap();
    reg.apply(second.as_bytes(), None, None).unwrap();
    let id = "claude-code";
    assert!(reg.approve_cli(id, &digest).is_err());
    let other = reg
        .list()
        .unwrap()
        .into_iter()
        .find(|i| i.id == id)
        .unwrap();
    assert!(other.enabled);
    reg.set_enabled(id, false).unwrap();
    assert!(meapet_addons::active_cli(&root.0, id).is_err());
    reg.set_enabled(id, true).unwrap();
    assert_eq!(
        reg.list()
            .unwrap()
            .iter()
            .filter(|item| item.enabled)
            .count(),
        2
    );
    let mut update: serde_json::Value = serde_json::from_str(second).unwrap();
    let mut revision = semver::Version::parse(update["version"].as_str().unwrap()).unwrap();
    revision.patch += 1;
    update["version"] = serde_json::Value::String(revision.to_string());
    reg.apply(&serde_json::to_vec(&update).unwrap(), Some(id), None)
        .unwrap();
    assert!(meapet_addons::active_cli(&root.0, id).is_ok());
    assert!(reg.approve_cli(id, &other.sha256).is_err());
    assert!(meapet_addons::active_cli(&root.0, "codex").is_ok());
    reg.rollback(id).unwrap();
    assert!(meapet_addons::active_cli(&root.0, id).is_ok());
    let db = rusqlite::Connection::open(root.0.join("addons/plugins.db")).unwrap();
    db.execute(
        "UPDATE plugins SET body=? WHERE id='claude-code'",
        [first.as_slice()],
    )
    .unwrap();
    assert!(meapet_addons::active_cli(&root.0, id).is_err());
    assert!(meapet_addons::active_cli(&root.0, "codex").is_ok());
}

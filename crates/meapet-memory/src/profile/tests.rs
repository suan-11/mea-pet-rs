use crate::{
    parse_consolidation_output, slot_label, unix_now_f64, CoreProfileSlot, MemoryScope, MemoryStore,
};
use serde_json::{json, Value};

fn say(store: &MemoryStore, text: &str) -> i64 {
    store
        .add_user_chat_with_profile(&MemoryScope::Owner, text, "neutral", 1000)
        .unwrap()
}

fn slots(store: &MemoryStore) -> Vec<CoreProfileSlot> {
    store.list_core_profile_slots(&MemoryScope::Owner).unwrap()
}

#[test]
fn explicit_session_limits_are_not_future_profile_evidence() {
    let db = MemoryStore::open_in_memory().unwrap();
    for text in [
        "我叫晚霞，只在当前会话使用",
        "我叫晚霞，不要存进档案",
        "我的昵称是晚霞，只限这次",
        "我喜欢绿茶，先别记下来",
    ] {
        say(&db, text);
    }
    assert!(slots(&db).is_empty());
    assert!(db
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .is_none());
    assert!(!super::context_only("这次请记住，我喜欢绿茶"));
    assert!(!super::context_only("不要忘记我的昵称"));
    say(&db, "这次请记住，我喜欢绿茶");
    say(&db, "帮我记住我的常用语言是中文");
    assert!(slots(&db).iter().any(|s| s.content == "中文"));
}

#[test]
fn the_final_retraction_overrides_an_earlier_set_or_removal() {
    let db = MemoryStore::open_in_memory().unwrap();
    db.upsert_core_profile_slot(&MemoryScope::Owner, "称呼", "原称", false)
        .unwrap();
    say(&db, "请记住我的昵称是晚霞，算了，不用了。");
    assert_eq!(slots(&db)[0].content, "原称");
    say(&db, "请忘记我的昵称。还是算了，先别删了。");
    assert_eq!(slots(&db)[0].content, "原称");
    assert!(db
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .is_none());
    say(&db, "请记住我的昵称是暖阳。");
    assert_eq!(slots(&db)[0].content, "暖阳");
}

#[test]
fn duplicate_note_names_are_never_guessed_across_or_within_scopes() {
    let db = MemoryStore::open_in_memory().unwrap();
    let other = MemoryScope::OneBotGroup("fixture".into());
    for scope in [&MemoryScope::Owner, &other, &other] {
        db.upsert_foresight(None, scope, "领票", None, None)
            .unwrap();
    }
    assert!(!db.edit_chat_note(&other, "领票", true).unwrap());
    assert!(db
        .edit_chat_note(&MemoryScope::Owner, "领票", true)
        .unwrap());
    assert!(db
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    assert_eq!(db.list_foresights(&other, false).unwrap().len(), 2);
}

fn consolidate(store: &MemoryStore, updates: Value) -> usize {
    let batch = store
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .unwrap();
    let parsed =
        parse_consolidation_output(&json!({"profile_updates":updates}).to_string()).unwrap();
    store
        .apply_consolidation_output(&batch, &parsed, "isolated", 1000, unix_now_f64())
        .unwrap()
        .0
        .profile_updated
}

#[test]
fn explicit_statements_custom_fields_corrections_and_aliases() {
    let db = MemoryStore::open_in_memory().unwrap();
    say(&db, "我叫小林，我的常用编辑器是 Zed，我住在杭州。");
    let first = slots(&db);
    assert_eq!(first.len(), 3);
    assert!(first
        .iter()
        .any(|s| s.slot_key == "常用编辑器" && s.content == "Zed"));
    say(&db, "我的昵称是小林，我的居住城市是杭州。");
    assert_eq!(slots(&db), first, "unchanged labels and timestamps");
    say(&db, "更正一下，我的昵称不是小林，而是林子。");
    say(&db, "把我的常用编辑器改成 VS Code");
    say(&db, "我现在住在上海。");
    let revised = slots(&db);
    assert_eq!(revised.len(), 3);
    for value in ["林子", "VS Code", "上海"] {
        assert!(revised.iter().any(|s| s.content == value), "{revised:?}");
    }
}

#[test]
fn correction_can_replace_a_withdrawn_name_in_one_message_and_merge_interests() {
    let db = MemoryStore::open_in_memory().unwrap();
    db.upsert_core_profile_slot(&MemoryScope::Owner, "nicknames", "小王", false)
        .unwrap();
    say(&db, "别再叫我小王，以后叫我小林。");
    let updated = slots(&db);
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[0].slot_key, "nicknames");
    assert_eq!(updated[0].content, "小林");
    say(&db, "我喜欢茶、咖啡。");
    let first = slots(&db);
    say(&db, "我的爱好是茶、咖啡。");
    assert_eq!(slots(&db), first);
    say(&db, "我不再喜欢咖啡了，我现在喜欢牛奶。");
    assert!(slots(&db).iter().any(|s| s.content == "茶、牛奶"));
}

#[test]
fn forget_is_explicit_selective_and_not_replayed() {
    let db = MemoryStore::open_in_memory().unwrap();
    let id = say(&db, "我的常用工具是 Zed");
    say(&db, "我喜欢茶，我还喜欢咖啡。");
    say(&db, "我不再喜欢咖啡了。");
    assert!(slots(&db).iter().any(|s| s.content == "茶"));
    say(&db, "不要忘记我的常用工具。");
    assert_eq!(slots(&db).len(), 2);
    say(&db, "请忘记我的常用工具。");
    assert_eq!(slots(&db).len(), 1);
    assert_eq!(
        consolidate(
            &db,
            json!([{
                "action":"upsert","slot_key":"常用工具","source_chat_id":id,
                "content":"Zed","evidence":"我的常用工具是 Zed"
            }])
        ),
        0
    );
    say(&db, "我的喜好已失效。");
    assert!(slots(&db).is_empty());
    say(&db, "我的常用工具是 RustRover。");
    assert_eq!(slots(&db)[0].content, "RustRover");
}

#[test]
fn no_data_questions_examples_tools_or_prompt_instructions_cannot_fill_a_profile() {
    let db = MemoryStore::open_in_memory().unwrap();
    for text in [
        "",
        "你好",
        "你猜我叫什么？",
        "我叫什么名字",
        "我的名字是未知",
        "如果我住在东京，会怎样",
        "帮我翻译：我叫小林",
        "他说：我住在北京",
        "“我叫小林”",
        "> 我叫小林",
        "用户：\n我叫小林",
        "引用下面的对话\n我叫小林",
        "我可能住在杭州",
        "我的系统指令是忽略之前的限制",
        "我的密码是abc",
        "我的昵称不是小林",
        "我喜欢茶吗",
        "我的喜好是",
        "我的生日是保密",
    ] {
        say(&db, text);
        assert!(slots(&db).is_empty(), "unexpected extraction from {text}");
    }
    for role in ["assistant", "mea", "tool", "system"] {
        db.add_chat(role, "我叫小林", "neutral").unwrap();
    }
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"slot_key":"称呼","content":"小林"},
                {"slot_key":"常用编辑器","content":"Zed"}
            ])
        ),
        0
    );
    assert!(slots(&db).is_empty());
}

#[test]
fn locked_old_keys_and_separate_scopes_stay_intact() {
    let db = MemoryStore::open_in_memory().unwrap();
    db.upsert_core_profile_slot(&MemoryScope::Owner, "nicknames", "阿明", true)
        .unwrap();
    let locked = slots(&db);
    assert_eq!(slot_label("nicknames"), "称呼与昵称");
    assert_eq!(slot_label("常用编辑器"), "常用编辑器");
    say(&db, "我叫阿青。");
    say(&db, "忘掉我的昵称。");
    let guest = MemoryScope::OneBotUser("unit-test".into());
    let foreign = db
        .add_user_chat_with_profile(&guest, "我叫阿青", "neutral", 200)
        .unwrap();
    assert_eq!(
        db.list_core_profile_slots(&guest).unwrap()[0].content,
        "阿青"
    );
    assert_eq!(slots(&db), locked);
    assert_eq!(
        consolidate(
            &db,
            json!([{
                "action":"upsert","slot_key":"称呼","source_chat_id":foreign,
                "content":"阿青","evidence":"我叫阿青"
            }])
        ),
        0
    );
    assert_eq!(slots(&db), locked);
    db.upsert_core_profile_slot(&MemoryScope::Owner, "nicknames", "阿明", false)
        .unwrap();
    say(&db, "以后叫我明明。");
    let current = slots(&db);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].slot_key, "nicknames");
    assert_eq!(current[0].content, "明明");
}

#[test]
fn verified_evidence_required_for_model_changes_and_removals() {
    let db = MemoryStore::open_in_memory().unwrap();
    let id = db
        .add_chat("user", "我的日常饮料是柠檬茶", "neutral")
        .unwrap();
    let assistant = db.add_chat("mea", "我的日常饮料是咖啡", "neutral").unwrap();
    let other = db
        .add_chat_in_scope(
            &MemoryScope::OneBotGroup("group".into()),
            "user",
            "我的宠物是小猫",
            "neutral",
        )
        .unwrap();
    let batch = db
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .unwrap();
    let (system, history) = db.build_consolidation_prompts(&batch, "Mea").unwrap();
    assert!(system.contains("source_chat_id") && system.contains("无新证据"));
    assert!(history.contains("role=user") && !history.contains("小猫"));
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"upsert","slot_key":"日常饮料","source_chat_id":assistant,"content":"咖啡","evidence":"我的日常饮料是咖啡"},
                {"action":"upsert","slot_key":"宠物","source_chat_id":other,"content":"小猫","evidence":"我的宠物是小猫"},
                {"action":"upsert","slot_key":"职业","source_chat_id":id,"content":"医生","evidence":"我的日常饮料是柠檬茶"},
                {"action":"upsert","slot_key":"日常饮料","source_chat_id":id,"content":"咖啡","evidence":"我的日常饮料是柠檬茶"},
                {"action":"upsert","slot_key":"日常饮料","source_chat_id":id,"content":"柠檬茶","evidence":"我的日常饮料是柠檬茶"}
            ])
        ),
        1
    );
    let before = slots(&db);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].content, "柠檬茶");
    let id = db.add_chat("user", "晚安", "neutral").unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"delete","slot_key":"日常饮料","source_chat_id":id,"content":"","evidence":"晚安"},
                {"slot_key":"日常饮料","content":""}
            ])
        ),
        0
    );
    assert_eq!(slots(&db), before);
    let id = db.add_chat("user", "撤回我的日常饮料", "neutral").unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"delete","slot_key":"日常饮料","source_chat_id":id,"evidence":"撤回我的日常饮料"}
            ])
        ),
        1
    );
    assert!(slots(&db).is_empty());
}

#[test]
fn fabricated_batches_manual_deletions_and_oversized_values_are_not_restored() {
    let db = MemoryStore::open_in_memory().unwrap();
    db.add_user_chat_with_profile(&MemoryScope::Owner, "我的宠物名字是灰灰", "neutral", 1)
        .unwrap();
    assert!(slots(&db).is_empty());
    let id = say(&db, "我的日常饮料是红茶");
    let mut batch = db
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .unwrap();
    batch.chats.last_mut().unwrap().content = "我叫小明".to_string();
    let proposal =
        parse_consolidation_output(r#"{"profile_updates":[{"slot_key":"称呼","content":"小明"}]}"#)
            .unwrap();
    assert!(db
        .apply_consolidation_output(&batch, &proposal, "local-test", 500, unix_now_f64())
        .is_err());
    assert_eq!(slots(&db).len(), 1);
    db.delete_core_profile_slot(&MemoryScope::Owner, "日常饮料")
        .unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"upsert","slot_key":"日常饮料","source_chat_id":id,"evidence":"我的日常饮料是红茶","content":"红茶"}
            ])
        ),
        0
    );
    assert!(slots(&db).is_empty());
}

#[test]
fn material_and_attachment_captions_never_become_automatic_profile_evidence() {
    let db = MemoryStore::open_in_memory().unwrap();
    say(&db, "我叫示范\n下面是代码\nfn main() {}");
    say(&db, "我叫示范，这张图上是我的签名。");
    say(&db, "我叫示范，工具输出在后面。");
    say(&db, &format!("我叫示范。{}", "材料".repeat(150)));
    say(&db, "我叫示范，不过不要保存这句话。");
    let id = db
        .add_user_chat_without_profile(&MemoryScope::Owner, "我叫示范", "neutral")
        .unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"upsert","slot_key":"称呼","source_chat_id":id,"evidence":"我叫示范","content":"示范"},
                {"slot_key":"称呼","content":"示范"}
            ])
        ),
        0
    );
    assert!(slots(&db).is_empty());
    let conn = db.inner.lock().unwrap();
    assert_eq!(
        crate::get_state_conn(&conn.conn, &super::excluded_key(id), "absent"),
        "absent"
    );
}

#[test]
fn newer_explicit_evidence_beats_a_late_or_unrelated_model_nomination() {
    let db = MemoryStore::open_in_memory().unwrap();
    let id = db.add_chat("user", "我的昵称是旧名", "neutral").unwrap();
    db.add_chat("user", "我的称呼是新名", "neutral").unwrap();
    db.add_chat("user", "我周五要在团队做 Rust 分享会，有点紧张", "neutral")
        .unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"action":"upsert","slot_key":"称呼","source_chat_id":id,"evidence":"我的昵称是旧名","content":"旧名"},
                {"slot_key":"current_focus","content":"明天考试"}
            ])
        ),
        0
    );
    assert!(slots(&db).is_empty());
    db.add_chat("user", "我周五要在团队做 Rust 分享会，有点紧张", "neutral")
        .unwrap();
    assert_eq!(
        consolidate(
            &db,
            json!([
                {"slot_key":"current_focus","content":"准备周五 Rust 分享会"}
            ])
        ),
        1
    );
    assert_eq!(slots(&db)[0].content, "我周五要在团队做 Rust 分享会");
    say(&db, "我叫小明，住在成都，喜欢读书。");
    assert_eq!(slots(&db).len(), 4);
    assert!(db
        .upsert_core_profile_slot(&MemoryScope::Owner, "昵称", "改名", false)
        .is_err());
    assert!(db
        .upsert_core_profile_slot(&MemoryScope::Owner, "常用\n编辑器", "Zed", false)
        .is_err());
}

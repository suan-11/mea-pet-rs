//! Save path only. No sockets, service startup, real credentials or profiles.
use meapet_config::ConfigV2;
use meapet_onebot::validate_onebot_config;

#[test]
fn passive_reverse_ws_round_trip_and_independent_rejections() {
    let mut old = ConfigV2::default();
    old.onebot.reverse_ws.access_token = "synthetic-not-a-credential".into();
    old.onebot.forward_ws.url = "unused".into();
    old.onebot.http_api.api_base = "unused".into();
    old.onebot.hub.host = "0.0.0.0".into();
    old.onebot.hub.push_urls = vec!["unused".into()];
    let mut form = serde_json::to_value(old.redacted_for_panel()).unwrap();
    let ob = &mut form["onebot"];
    ob["enabled"] = true.into();
    ob["allow"]["private"] = false.into();
    ob["allow"]["groups"] = false.into();
    ob["reply_mode"] = "hub".into();
    ob["reverse_ws"]["enabled"] = true.into();
    ob["reverse_ws"]["host"] = "127.0.0.1".into();
    ob["reverse_ws"]["port"] = 6199.into();
    ob["reverse_ws"]["path"] = "/ws".into();
    let mut next: ConfigV2 = serde_json::from_str(&form.to_string()).unwrap();
    next.restore_redacted_secrets(&old);
    next.onebot.normalize_limits();
    assert!(validate_onebot_config(&next.onebot).is_empty());
    assert_eq!(
        next.onebot.reverse_ws.access_token,
        old.onebot.reverse_ws.access_token
    );
    let dir = std::env::temp_dir().join(format!(
        "meapet-passive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("synthetic.json");
    old.save(&file).unwrap();
    next.save(&file).unwrap();
    let saved = ConfigV2::load_or_migrate(&file).unwrap().0;
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert_eq!(saved.onebot, next.onebot);

    let mut bad = next.onebot;
    bad.reply_mode = "pet".into();
    assert!(validate_onebot_config(&bad).is_empty());
    let mut receive_only = bad.clone();
    receive_only.reverse_ws.enabled = false;
    receive_only.http_post.enabled = true;
    assert!(validate_onebot_config(&receive_only).is_empty());
    receive_only.allow.private = true;
    assert!(validate_onebot_config(&receive_only)
        .iter()
        .any(|s| s.contains("http_api")));
    bad.reverse_ws.host = "ws://127.0.0.1:6199/ws".into();
    let reasons = validate_onebot_config(&bad);
    assert_eq!(reasons.len(), 1);
    assert!(reasons[0].starts_with("onebot.reverse_ws.host"));
    bad.reply_mode = "hub".into();
    bad.reverse_ws.host = "0.0.0.0".into();
    assert_eq!(validate_onebot_config(&bad).len(), 1);
}

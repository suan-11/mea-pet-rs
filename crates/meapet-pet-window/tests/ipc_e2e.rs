//! End-to-end local Named Pipe / Unix Socket IPC integration test against a live
//! `meapet-pet-window` binary process.
//!
//! Spawns `meapet-pet-window` with a generated temporary alpha PNG sprite (zero external
//! repo asset dependency), connects via `meapet_protocol::IpcClient`, benchmarks 25x
//! Ping/Pong RTT (< 10 ms), sends Chinese UTF-8 `SubmitChat`, `TriggerMotion`,
//! `SetExpression`, `SetStandbyClickThrough`, `GetState`, and `Shutdown`, and verifies
//! clean process exit with zero orphans.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use image::{Rgba, RgbaImage};
use meapet_protocol::{IpcClient, PanelCommand, PetToPanel};

/// Nearest-rank 0-based index for percentile `pct` (`1..=100`) over `len` sorted samples:
/// `ceil(len * pct / 100) - 1`, clamped to `0..len`.
fn nearest_rank_index(len: usize, pct: usize) -> usize {
    debug_assert!(len > 0);
    let p = pct.clamp(1, 100);
    len.saturating_mul(p)
        .div_ceil(100)
        .saturating_sub(1)
        .min(len - 1)
}

#[test]
fn nearest_rank_percentile_indices_match_definition() {
    assert_eq!(nearest_rank_index(1, 50), 0);
    assert_eq!(nearest_rank_index(1, 95), 0);
    assert_eq!(nearest_rank_index(10, 50), 4);
    assert_eq!(nearest_rank_index(10, 95), 9);
    assert_eq!(nearest_rank_index(25, 50), 12);
    assert_eq!(nearest_rank_index(25, 95), 23);
    assert_eq!(nearest_rank_index(100, 50), 49);
    assert_eq!(nearest_rank_index(100, 95), 94);
}

#[test]
fn live_pet_window_ipc_roundtrip_chinese_utf8_and_sub_10ms_latency() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let sprite_path = std::env::temp_dir().join(format!("meapet_ipc_e2e_{stamp}.png"));

    // Generate a 64x64 RGBA PNG: transparent border, opaque center.
    let mut img = RgbaImage::new(64, 64);
    for y in 0..64 {
        for x in 0..64 {
            if (16..48).contains(&x) && (16..48).contains(&y) {
                img.put_pixel(x, y, Rgba([240, 180, 190, 255]));
            } else {
                img.put_pixel(x, y, Rgba([0, 0, 0, 0]));
            }
        }
    }
    img.save(&sprite_path).expect("write temp PNG sprite");

    let endpoint = format!("pet-e2e-{}-{stamp}", std::process::id());
    let bin = env!("CARGO_BIN_EXE_meapet-pet-window");
    let mut child = Command::new(bin)
        .arg("--sprite")
        .arg(&sprite_path)
        .arg("--ipc-endpoint")
        .arg(&endpoint)
        .arg("--x")
        .arg("120")
        .arg("--y")
        .arg("120")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn meapet-pet-window binary");

    let test_result = (|| -> Result<(), String> {
        let client = IpcClient::connect_with_timeout(&endpoint, Duration::from_secs(5))
            .map_err(|e| format!("IPC connect failed: {e}"))?;

        // 1. 25x Ping/Pong RTT benchmark (must be << 10 ms)
        let mut rtts_ms = Vec::with_capacity(25);
        for _ in 0..25 {
            let reply = client
                .ping(Duration::from_secs(2))
                .map_err(|e| format!("ping failed: {e}"))?;
            rtts_ms.push(reply.rtt.as_secs_f64() * 1000.0);
        }
        rtts_ms.sort_by(|a, b| a.total_cmp(b));
        let n = rtts_ms.len();
        let p50 = rtts_ms[nearest_rank_index(n, 50)];
        let p95 = rtts_ms[nearest_rank_index(n, 95)];
        let max = rtts_ms[n - 1];
        assert!(
            p95 < 10.0,
            "IPC p95 RTT exceeded 10 ms budget: p50={p50:.3}ms p95={p95:.3}ms max={max:.3}ms"
        );

        // 2. Chinese UTF-8 SubmitChat + motion trigger
        let chinese_msg = "你好，Mea！测试中文输入法与双进程IPC".to_string();
        let chat_reply = client
            .send_command_and_wait_reply(
                PanelCommand::SubmitChat {
                    route: None,
                    text: chinese_msg.clone(),
                    motion_group: Some("Idle".to_string()),
                    motion_index: Some(0),
                    attachments: Vec::new(),
                },
                Duration::from_secs(2),
            )
            .map_err(|e| format!("SubmitChat failed: {e}"))?;
        match chat_reply {
            PetToPanel::CommandAck { ok, state, .. } => {
                assert!(ok, "SubmitChat ack not ok");
                assert_eq!(state.last_chat_text.as_deref(), Some(chinese_msg.as_str()));
                assert_eq!(state.chat_count, 1);
                assert_eq!(state.last_motion.as_deref(), Some("Idle:0"));
            }
            other => return Err(format!("unexpected SubmitChat reply: {other:?}")),
        }

        // 3. TriggerMotion + SetExpression + SetStandbyClickThrough
        let motion_reply = client
            .send_command_and_wait_reply(
                PanelCommand::TriggerMotion {
                    group: "Angry".to_string(),
                    index: 0,
                },
                Duration::from_secs(2),
            )
            .map_err(|e| format!("TriggerMotion failed: {e}"))?;
        assert!(matches!(
            motion_reply,
            PetToPanel::CommandAck { ok: true, ref state, .. }
                if state.last_motion.as_deref() == Some("Angry:0")
        ));

        let expr_reply = client
            .send_command_and_wait_reply(
                PanelCommand::SetExpression {
                    name: "happy".to_string(),
                },
                Duration::from_secs(2),
            )
            .map_err(|e| format!("SetExpression failed: {e}"))?;
        assert!(matches!(
            expr_reply,
            PetToPanel::CommandAck { ok: true, ref state, .. }
                if state.last_expression.as_deref() == Some("happy")
        ));

        let standby_reply = client
            .send_command_and_wait_reply(
                PanelCommand::SetStandbyClickThrough { enabled: true },
                Duration::from_secs(2),
            )
            .map_err(|e| format!("SetStandbyClickThrough failed: {e}"))?;
        assert!(matches!(
            standby_reply,
            PetToPanel::CommandAck { ok: true, ref state, .. } if state.standby_click_through
        ));

        // 4. GetState verifies persisted snapshot
        let snap = client
            .get_state(Duration::from_secs(2))
            .map_err(|e| format!("GetState failed: {e}"))?;
        assert_eq!(snap.render_mode, "sprite");
        assert_eq!(snap.window_size, [64, 64]);
        assert!(snap.standby_click_through);
        assert_eq!(snap.chat_count, 1);

        // 5. Shutdown cleanly exits the pet window process
        let shutdown_reply = client
            .send_command_and_wait_reply(PanelCommand::Shutdown, Duration::from_secs(2))
            .map_err(|e| format!("Shutdown failed: {e}"))?;
        assert!(matches!(
            shutdown_reply,
            PetToPanel::CommandAck { ok: true, .. }
        ));

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    assert!(
                        status.success(),
                        "pet-window did not exit cleanly after IPC Shutdown: {status}"
                    );
                    break;
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25));
                }
                Ok(None) => return Err("pet-window did not exit within 3s of Shutdown".to_string()),
                Err(e) => return Err(format!("try_wait failed: {e}")),
            }
        }

        println!(
            "live_pet_window_ipc_e2e: 25x ping p50={p50:.3}ms p95={p95:.3}ms max={max:.3}ms"
        );
        Ok(())
    })();

    // Always clean up child and temp sprite even if an assertion failed.
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_file(&sprite_path);

    if let Err(msg) = test_result {
        panic!("{msg}");
    }
}

//! Local black-box exercise for the native OneBot chat handler. No desktop,
//! no profile arguments, no credentials and no connection to a QQ account.
#[path = "../tests/support/onebot.rs"]
mod mock;

use futures_util::StreamExt;
use meapet_core::{AppRuntime, RuntimeOptions};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> io::Result<()> {
    if std::env::args_os().len() != 1 {
        eprintln!("仅从标准输入逐行读入 UTF-8 文本。模拟 OneBot，不会连接真实 QQ。");
        std::process::exit(2);
    }
    let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
        .await
        .expect("in-memory runtime");
    let mut peer = mock::synthetic(&rt).await;
    let received = Arc::new(Mutex::new(Vec::new()));
    let frames = Arc::clone(&received);
    let bot = tokio::spawn(async move {
        let mut id = 0;
        while let Some(Ok(msg)) = peer.next().await {
            if !msg.is_text() {
                continue;
            }
            let frame: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            assert!(matches!(
                frame["action"].as_str(),
                Some("send_private_msg" | "send_group_msg")
            ));
            frames
                .lock()
                .unwrap()
                .push(json!({"action":frame["action"],"params":frame["params"]}));
            id += 1;
            mock::ack(
                &mut peer,
                &frame,
                json!({"status":"ok","retcode":0,"data":{"message_id":id}}),
            )
            .await;
        }
    });
    let mut next = Value::Null;
    let mut stdout = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let text = line.trim_start_matches('\u{feff}').trim();
        if text.is_empty() {
            continue;
        }
        let mut request = json!({"action":"match_chat","text":text});
        if next.is_string() {
            request["qq_next"] = next.take();
        }
        let (ok, detail, mut reply) = mock::invoke(&rt, true, mock::cmd(request)).await;
        if !ok {
            // An unhandled utterance would fall through to MCP or the model.
            // Neither is configured in this memory-only simulation.
            assert_eq!(detail, "没有可用的本机数据目录。");
        } else if reply["kind"] == "onebot_review" {
            assert!(reply["seal"].is_string());
            let commit = json!({"action":"onebot_confirm","seal":reply["seal"]});
            reply = mock::call(&rt, commit).await;
        }
        next = reply["qq_next"].clone();
        let actions = std::mem::take(&mut *received.lock().unwrap());
        let tag = if !ok {
            "other"
        } else if reply["status"] == "accepted" && !actions.is_empty() {
            "simulated_send"
        } else if reply["failed"] == true {
            "blocked"
        } else if next.as_str().is_some_and(|s| !s.starts_with("topic.")) {
            "question"
        } else if reply["output"]
            .as_str()
            .is_some_and(|s| s.starts_with("已取消"))
        {
            "cancelled"
        } else {
            "information"
        };
        let result = json!({"simulation":true,"kind":tag,"reply":reply["output"],"calls":actions.len(),"actions":actions});
        writeln!(stdout, "{result}")?;
        stdout.flush()?;
    }
    rt.shutdown().await;
    bot.abort();
    Ok(())
}

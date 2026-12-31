//! Developer-only loopback conformance check, using the same ACP parser,
//! temporary profiles and process supervision as the host. No user prompts.
#[path = "../src/acp_profile.rs"]
mod profile;
use meapet_agent::acp::{Client, Fault};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

type Check<T> = Result<T, &'static str>;
const RESPONSE: &str = "MEAPET_LOCAL_ACP_OK";

#[derive(Default)]
struct Counts {
    calls: AtomicUsize,
    rejected: AtomicUsize,
}

// Dedicated fixture bound to an ephemeral loopback port. Receives no files or
// secrets. Cloud provider plugins are disabled, and retries and tools denied.
async fn fixture(
    cmd: &mut Command,
    kind: &str,
    dir: &Path,
    counts: Arc<Counts>,
) -> Check<tokio::task::JoinHandle<()>> {
    use axum::{http::StatusCode, routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "bind")?;
    let addr = listener.local_addr().map_err(|_| "address")?;
    profile::local_endpoint(cmd, kind, dir, addr, "local-fixture-not-a-key")?;
    let app = Router::new().route(
        "/v1/chat/completions",
        post(
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                let seen = counts.calls.fetch_add(1, Ordering::SeqCst);
                if seen != 0
                    || headers.get("authorization").and_then(|s| s.to_str().ok())
                        != Some("Bearer local-fixture-not-a-key")
                    || !profile::matches_request(&body, "MEAPET_TRANSPORT_CHECK")
                {
                    counts.rejected.fetch_add(1, Ordering::SeqCst);
                    return Err(StatusCode::BAD_REQUEST);
                }
                Ok((
                    [("content-type", "text/event-stream")],
                    profile::sse(RESPONSE),
                ))
            },
        ),
    );
    Ok(tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    }))
}

fn talk(client: &mut Client<'_>, cwd: &Path, fixture: bool, report: &mut Value) -> Check<()> {
    fn fail(e: Fault, report: &mut Value) -> &'static str {
        match e {
            Fault::Rpc(n) => {
                report["rpc_code"] = json!(n);
                if n == -32000 {
                    "authentication required"
                } else {
                    "RPC failed"
                }
            }
            Fault::Invalid => "protocol",
            Fault::Closed => "connection closed",
            Fault::Denied => {
                report["denied"] = json!(1);
                "host permission refused"
            }
        }
    }
    report["stage"] = json!("initialize");
    let methods = client.initialize().map_err(|e| fail(e, report))?;
    report["auth_methods"] = json!(methods);
    report["initialized"] = json!(true);
    report["stage"] = json!("session/new");
    let r = client.open(cwd).map_err(|e| fail(e, report))?;
    report["session"] = json!(true);
    if !fixture {
        return Ok(());
    }
    if !profile::model_matches(report["adapter"].as_str().unwrap_or_default(), &r) {
        return Err("test model not confirmed; no prompt");
    }
    report["model_confirmed"] = json!(true);
    report["stage"] = json!("session/prompt");
    let reply = client
        .prompt("MEAPET_TRANSPORT_CHECK")
        .map_err(|e| fail(e, report))?;
    if reply.trim() != RESPONSE {
        return Err("unexpected fixture reply");
    }
    report["verified_reply"] = json!(true);
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Check<()> {
    let mut args = std::env::args().skip(1);
    let kind = args.next().ok_or("adapter")?;
    let program = PathBuf::from(args.next().ok_or("program")?);
    let entry = args.next().map(PathBuf::from);
    let use_fixture = matches!(kind.as_str(), "deepseek" | "hermes")
        && std::env::var("MEAPET_ACP_LOOPBACK").as_deref() == Ok("1");
    if args.next().is_some() {
        return Err("unexpected arguments");
    }
    let profile = profile::Profile::new()?;
    let counts = Arc::new(Counts::default());
    let mut command = profile::launch(&program, entry.as_deref(), &kind, &profile.dir)?;
    let mut report = json!({"adapter":kind,"initialized":false,"session":false,"denied":0,"verified_reply":false,"fixture":use_fixture});
    let server = if use_fixture {
        Some(fixture(&mut command, &kind, &profile.dir, counts.clone()).await?)
    } else {
        None
    };
    let cwd = profile.dir.join("workspace");
    let (mut report, outcome) = tokio::task::spawn_blocking(move || {
        let result = profile::supervise(
            command,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(110),
            use_fixture,
            |read, mut write| {
                talk(
                    &mut Client::for_adapter(read, &mut write, &kind),
                    &cwd,
                    use_fixture,
                    &mut report,
                )
            },
        );
        (report, result)
    })
    .await
    .map_err(|_| "probe failed")?;
    if let Some(task) = server {
        task.abort();
        let _ = task.await;
    }
    let total = counts.calls.load(Ordering::SeqCst);
    let rejected = counts.rejected.load(Ordering::SeqCst);
    report["fixture_attempts"] = json!(total);
    report["fixture_rejected"] = json!(rejected);
    report["fixture_calls"] = json!(total - rejected);
    if let Err(reason) = outcome {
        report["failure"] = json!(reason);
    }
    println!("{report}");
    outcome?;
    if use_fixture && total - rejected != 1 {
        return Err("expected one accepted loopback request");
    }
    Ok(())
}

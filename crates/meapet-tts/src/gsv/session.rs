//! One local model at a time. Keep bundled voices warm briefly between reply
//! segments. A custom reference is always loaded fresh, even at the same path.
use super::{
    request::{Reference, ReferenceChange, Request},
    GSV_WORKER,
};
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const IDLE: Duration = Duration::from_secs(30);
pub(super) const REJECTED: &str = "GPT-SoVITS 中文回听未通过，重试后仍无法确认朗读完整，已取消播放";

pub(super) struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    // No job text or output paths. Packaged mood references may change
    // only after a worker has advertised support in its first reply.
    settings: Request,
    can_switch: bool,
    last_used: Instant,
    next: usize,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Deserialize)]
struct Reply {
    index: usize,
    complete: bool,
    #[serde(default)]
    can_switch: bool,
}

impl Reply {
    /// The worker consumes a sequence number even when readback fails.
    /// A rejected recording leaves the model and pipe usable.
    fn accept(self, next: &mut usize) -> Result<bool, String> {
        if self.index != *next {
            return Err("GPT-SoVITS 应答序号错误".into());
        }
        *next += 1;
        Ok(self.complete)
    }
}

impl Session {
    fn start(cmd: &mut Command, settings: Request) -> Result<Self, String> {
        let mut child = cmd
            .arg("--session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动原生 GPT-SoVITS 失败 {e}"))?;
        Ok(Self {
            input: child.stdin.take().expect("piped stdin"),
            output: BufReader::new(child.stdout.take().expect("piped stdout")),
            child,
            settings,
            can_switch: false,
            last_used: Instant::now(),
            next: 0,
        })
    }

    fn send(
        &mut self,
        payload: &[u8],
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let Self {
            input,
            output,
            child,
            ..
        } = self;
        let reply = thread::scope(|scope| {
            let (tx, rx) = mpsc::sync_channel(1);
            // Both pipe writes and reads can block. Killing the worker on the
            // host deadline guarantees that either operation can finish.
            scope.spawn(move || {
                let mut exchange = || -> std::io::Result<Reply> {
                    input.write_all(payload)?;
                    input.write_all(b"\n")?;
                    let mut line = String::new();
                    output.read_line(&mut line)?;
                    #[cfg(test)]
                    if let Some(dir) = std::env::var_os("MEAPET_GSV_TEST_OUT") {
                        // Only timing, counters and flags. No prompts or input text.
                        let mut report = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(std::path::PathBuf::from(dir).join("worker.jsonl"))?;
                        report.write_all(line.as_bytes())?;
                        eprintln!("worker {}", line.trim_end());
                    }
                    Ok(serde_json::from_str(&line)?)
                };
                let _ = tx.send(exchange());
            });
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                if cancel.is_cancelled() || left.is_zero() {
                    let _ = child.kill();
                    break Err(if cancel.is_cancelled() {
                        "GPT-SoVITS 已取消"
                    } else {
                        "GPT-SoVITS 超时或进程异常"
                    }
                    .to_string());
                }
                match rx.recv_timeout(left.min(Duration::from_millis(40))) {
                    Ok(Ok(reply)) => break Ok(reply),
                    Ok(Err(err)) => break Err(format!("GPT-SoVITS 进程通信失败 {err}")),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        break Err("GPT-SoVITS 通信线程退出".into());
                    }
                }
            }
        })?;
        self.can_switch = reply.can_switch;
        let complete = reply.accept(&mut self.next)?;
        self.last_used = Instant::now();
        Ok(complete)
    }

    fn expire_when_idle(&self) {
        let id = self.child.id();
        thread::spawn(move || {
            let mut remaining = IDLE;
            loop {
                thread::sleep(remaining);
                let mut slot = GSV_WORKER.lock().unwrap_or_else(|e| e.into_inner());
                let Some(session) = slot.as_ref().filter(|s| s.child.id() == id) else {
                    break;
                };
                remaining = IDLE.saturating_sub(session.last_used.elapsed());
                if remaining.is_zero() {
                    *slot = None;
                    break;
                }
            }
        });
    }
}

fn switch_references(old: &Request, new: &Request) -> Option<ReferenceChange> {
    let (previous, current) = (old.check.as_ref()?, new.check.as_ref()?);
    previous.alternate.as_ref()?;
    if old.model != new.model
        || old.language != "zh"
        || new.language != old.language
        || old.top_k != new.top_k
        || old.top_p != new.top_p
        || old.temperature != new.temperature
        || old.seed != new.seed
        || previous.library != current.library
        || previous.recognizer != current.recognizer
    {
        return None;
    }
    Some(ReferenceChange {
        primary: Reference {
            audio: new.reference.clone(),
            prompt: new.prompt.clone(),
            language: new.reference_language.clone(),
        },
        alternate: current.alternate.clone()?,
    })
}

pub(super) fn run(
    slot: &mut Option<Session>,
    cmd: &mut Command,
    mut request: Request,
    keep: bool,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let mut jobs = std::mem::take(&mut request.jobs);
    if jobs.len() != 1 {
        return Err("GPT-SoVITS 桌面会话每次只接收一条请求".to_owned());
    }
    let reuse = keep
        && slot.as_mut().is_some_and(|s| {
            if s.last_used.elapsed() >= IDLE || !matches!(s.child.try_wait(), Ok(None)) {
                return false;
            }
            if s.settings == request {
                return true;
            }
            if s.can_switch {
                jobs[0].references = switch_references(&s.settings, &request);
                return jobs[0].references.is_some();
            }
            false
        });
    let payload = if reuse {
        let bytes = serde_json::to_vec(&jobs[0]).map_err(|e| e.to_string())?;
        // A failed exchange discards the worker. A failed readback still
        // leaves the worker on the newly activated reference pair.
        slot.as_mut().expect("reused worker").settings = request;
        bytes
    } else {
        *slot = None;
        request.jobs = jobs;
        let bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
        request.jobs.clear();
        *slot = Some(Session::start(cmd, request)?);
        bytes
    };
    let session = slot.as_mut().expect("new or reused worker");
    let result = session.send(&payload, deadline, cancel);
    if !keep || result.is_err() {
        *slot = None;
    } else if !reuse {
        session.expire_when_idle();
    }
    if result? {
        Ok(())
    } else {
        Err(REJECTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_swap_known_moods_on_the_same_checked_mandarin_model() {
        let bundled = |name: &str| Request {
            reference: format!("jp_{name}.wav").into(),
            prompt: format!("primary {name}"),
            reference_language: "ja".into(),
            model: "mea".into(),
            language: "zh".into(),
            top_k: 5,
            top_p: 1.,
            temperature: 1.,
            seed: 0,
            jobs: Vec::new(),
            check: Some(super::super::request::MandarinCheck {
                library: "sherpa".into(),
                recognizer: "gsv-zh".into(),
                alternate: Some(Reference {
                    audio: format!("zh_{name}.wav").into(),
                    prompt: format!("alternate {name}"),
                    language: "zh".into(),
                }),
            }),
        };
        let normal = bundled("normal");
        let mut soft = bundled("soft");
        let change = switch_references(&normal, &soft).unwrap();
        assert_eq!(change.primary.prompt, "primary soft");
        assert_eq!(change.alternate.prompt, "alternate soft");
        soft.top_p = 0.8;
        assert!(switch_references(&normal, &soft).is_none());
        soft.top_p = 1.;
        soft.check.as_mut().unwrap().alternate = None;
        assert!(switch_references(&normal, &soft).is_none());
        assert!(switch_references(&soft, &normal).is_none());
        let mut other = bundled("clam");
        other.model = "other".into();
        assert!(switch_references(&normal, &other).is_none());
        let legacy: Reply = serde_json::from_str(r#"{"index":0,"complete":true}"#).unwrap();
        assert!(!legacy.can_switch);
    }

    #[test]
    fn rejected_clip_does_not_desynchronize_following_reply() {
        let mut index = 0;
        let incomplete = Reply {
            can_switch: true,
            index: 0,
            complete: false,
        };
        assert!(!incomplete.accept(&mut index).unwrap());
        let stale = Reply {
            can_switch: true,
            index: 0,
            complete: true,
        };
        assert!(stale.accept(&mut index).is_err());
        assert_eq!(index, 1);
        let good = Reply {
            can_switch: true,
            index: 1,
            complete: true,
        };
        assert!(good.accept(&mut index).unwrap());
        assert_eq!(index, 2);
    }
}

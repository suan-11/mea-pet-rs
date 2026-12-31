//! API 3 CLI rules. Parsing, preview, detection and fixture checks never execute a program.
//! An adapter cannot choose a directory, set environment variables or supply a script.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

type Check<T> = Result<T, &'static str>;
type Conditions = BTreeMap<String, Value>;

/// Every category has the same text-in, text-out boundary. Generic questions
/// always require per-request review, including with a locally bound adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Review,
    Diagnose,
    Plan,
    Explain,
    Ask,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsultSpec {
    pub purposes: Vec<Purpose>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl ConsultSpec {
    fn validate(&self) -> Check<()> {
        let p = &self.purposes;
        if p.is_empty()
            || p.len() > 5
            || p.iter().enumerate().any(|(i, v)| p[..i].contains(v))
            || self.aliases.len() > 8
            || self.aliases.iter().enumerate().any(|(i, s)| {
                !valid_name(s)
                    || s != &s.to_ascii_lowercase()
                    || matches!(s.as_str(), "cli" | "harness" | "git" | "status" | "list")
                    || self.aliases[..i].contains(s)
            })
        {
            return Err("invalid CLI consultation capabilities or aliases");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CliSpec {
    pub detect: Vec<String>,
    /// Opt-in metadata. It narrows routing and can never grant an operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consult: Option<ConsultSpec>,
    #[serde(default)]
    mode: Execution,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    exit_map: BTreeMap<String, Failure>,
    input: Input,
    launch: Vec<String>,
    #[serde(default)]
    resume: Option<Vec<String>>,
    #[serde(default)]
    model_flag: Option<String>,
    output: Output,
    tests: Vec<Fixture>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Input {
    Stdin,
    Argument,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Format {
    Acp,
    Text,
    Json,
    Jsonl,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Output {
    format: Format,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    when: Conditions,
    #[serde(default)]
    skip_nonempty: Vec<String>,
    #[serde(default)]
    session: Vec<String>,
    #[serde(default)]
    session_when: Conditions,
    #[serde(default)]
    success: Conditions,
    #[serde(default)]
    failure: Vec<Conditions>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    stdout: String,
    status: i32,
    expect: Option<String>,
    session: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    pub session: Option<String>,
}

fn valid_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && !matches!(
            lower.as_str(),
            "cmd"
                | "powershell"
                | "pwsh"
                | "sh"
                | "bash"
                | "dash"
                | "zsh"
                | "fish"
                | "cscript"
                | "wscript"
                | "mshta"
                | "rundll32"
                | "node"
                | "deno"
                | "bun"
                | "python"
                | "python3"
                | "ruby"
                | "perl"
                | "env"
                | "npx"
                | "npm"
                | "sudo"
                | "con"
                | "prn"
                | "aux"
                | "nul"
        )
}

pub(crate) fn valid_session(s: &str) -> bool {
    s.len() <= 160
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'))
}

fn valid_argument(arg: &str) -> bool {
    let key = arg.to_ascii_lowercase().replace('_', "-");
    !arg.is_empty()
        && arg.len() <= 128
        && arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.=".contains(&b))
        && ![
            "yolo",
            "bypass",
            "dangerous",
            "skip-trust",
            "auto-approve",
            "auto-edit",
            "auto-accept",
            "full-auto",
            "allow-all",
            "skip-permissions",
            "acceptedits",
            "no-sandbox",
            "trust-all",
            "unrestricted",
            "workspace-write",
        ]
        .iter()
        .any(|word| key.contains(word))
        && !matches!(
            key.split('=').next(),
            Some("-y" | "--config" | "-c" | "--settings" | "--allowedtools" | "--allowed-tools")
        )
}

fn valid_pointer(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 128
        && path[1..].split('/').all(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

fn matches_fields(record: &Value, fields: &Conditions) -> bool {
    fields.iter().all(|(key, v)| record.pointer(key) == Some(v))
}

fn nonempty(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(false) => false,
        Value::Array(a) => !a.is_empty(),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Immutable shipped bytes for installation via the normal API 3 registry.
/// Aliases are understood in chat, but must never serve as installation IDs.
pub fn shipped_template(id: &str) -> Option<&'static str> {
    crate::discovery::Harness::named(id)
        .filter(|h| h.id == id)
        .map(|h| h.sample)
}

impl CliSpec {
    /// Structural checks and positive/negative replay are required on every new digest.
    pub fn validate(&self) -> Check<()> {
        if let Some(c) = &self.consult {
            c.validate()?;
        }
        if self
            .timeout_ms
            .is_some_and(|n| !(100..=120_000).contains(&n))
            || self.exit_map.len() > 16
            || self
                .exit_map
                .keys()
                .any(|k| !k.parse::<u8>().is_ok_and(|v| v != 0 && v.to_string() == *k))
        {
            return Err("invalid CLI timeout or exit code map");
        }
        if self.detect.is_empty()
            || self.detect.len() > 8
            || !self.detect.iter().all(|s| valid_name(s))
        {
            return Err("invalid CLI executable names");
        }
        // Shipped network CLIs have an audited argument shape and are handoff-only.
        // Local manifests may revise their output parser, never remove this boundary.
        for h in crate::discovery::SHIPPED
            .iter()
            .chain(crate::discovery::VALIDATION_ONLY)
        {
            if self
                .detect
                .iter()
                .any(|n| n.eq_ignore_ascii_case(h.cmd) || n.eq_ignore_ascii_case(h.id))
            {
                let mut known: Value =
                    serde_json::from_str(h.sample).map_err(|_| "invalid built-in CLI rules")?;
                let reference: CliSpec = serde_json::from_value(known["cli"].take())
                    .map_err(|_| "invalid CLI reference")?;
                if self.detect != reference.detect
                    || self.input != reference.input
                    || self.launch != reference.launch
                    || self.resume != reference.resume
                    || self.model_flag != reference.model_flag
                    || self.mode != Execution::Manual
                {
                    return Err("CLI arguments exceed reviewed provider options");
                }
            }
        }
        if self
            .model_flag
            .as_ref()
            .is_some_and(|f| !f.starts_with('-') || !valid_argument(f) || f.contains('='))
        {
            return Err("invalid CLI model flag");
        }
        for (args, resuming) in
            std::iter::once((&self.launch, false)).chain(self.resume.iter().map(|a| (a, true)))
        {
            let count = |name: &str| args.iter().filter(|a| *a == name).count();
            if args.len() > 32
                || count("{prompt}") != usize::from(self.input == Input::Argument)
                || count("{session}") != usize::from(resuming)
                || count("{model}") != usize::from(self.model_flag.is_some())
                || args.iter().any(|s| {
                    !matches!(s.as_str(), "{prompt}" | "{session}" | "{model}")
                        && !valid_argument(s)
                })
            {
                return Err("invalid CLI arguments, placeholders or permission flags");
            }
        }
        let out = &self.output;
        if self.uses_acp()
            && (!self.is_offline()
                || !self.use_stdin()
                || self.can_resume()
                || !self.exit_map.is_empty())
        {
            return Err("ACP requires a fresh offline stdio session");
        }
        let structured = matches!(out.format, Format::Json | Format::Jsonl);
        if structured != out.text.is_some()
            || self.resume.is_some() && out.session.is_empty()
            || !structured
                && (!out.session.is_empty()
                    || !out.when.is_empty()
                    || !out.success.is_empty()
                    || !out.failure.is_empty()
                    || !out.skip_nonempty.is_empty())
            || out.session.is_empty() && !out.session_when.is_empty()
            || out.failure.len() > 12
            || out.failure.iter().any(Conditions::is_empty)
            || out.session.len() > 4
            || out.skip_nonempty.len() > 8
            || !out
                .text
                .iter()
                .chain(&out.session)
                .chain(&out.skip_nonempty)
                .all(|p| valid_pointer(p))
        {
            return Err("invalid CLI output rules");
        }
        for fields in [&out.when, &out.session_when, &out.success]
            .into_iter()
            .chain(&out.failure)
        {
            if fields.len() > 8
                || fields.iter().any(|(p, v)| {
                    !valid_pointer(p)
                        || !(v.is_boolean()
                            || v.is_number()
                            || v.as_str().is_some_and(|s| s.len() <= 128))
                })
            {
                return Err("invalid CLI output condition");
            }
        }
        if self.tests.len() > 16
            || !self
                .tests
                .iter()
                .any(|t| t.expect.is_some() && (self.resume.is_none() || t.session.is_some()))
            || !self.tests.iter().any(|t| t.expect.is_none())
        {
            return Err("CLI requires a success and a failure fixture");
        }
        for t in &self.tests {
            match (self.decode(&t.stdout, t.status), &t.expect) {
                (Ok(reply), Some(text)) if reply.text == *text && reply.session == t.session => (),
                (Err(_), None) if t.session.is_none() => (),
                _ => return Err("CLI output fixture failed"),
            }
        }
        Ok(())
    }

    /// Only public template data. No local paths, prompts, fixture bodies or credentials.
    pub fn preview(&self) -> Value {
        serde_json::json!({
            "mode": self.mode, "consult":self.consult, "timeout_ms": self.timeout_ms(), "exit_map":self.exit_map,
            "detect": self.detect, "input": self.input, "launch": self.launch,
            "resume": self.resume, "model_flag": self.model_flag, "output": self.output,
            "tests_passed": self.tests.len()
        })
    }

    pub fn can_resume(&self) -> bool {
        self.resume.is_some()
    }

    pub(crate) fn accepts_model(&self) -> bool {
        self.model_flag.is_some()
    }

    pub(crate) fn use_stdin(&self) -> bool {
        self.input == Input::Stdin
    }

    pub(crate) fn arguments(
        &self,
        prompt: &str,
        model: &str,
        session: Option<&str>,
    ) -> Check<Vec<String>> {
        let template = if session.is_some() {
            self.resume.as_ref().ok_or("CLI adapter cannot resume")?
        } else {
            &self.launch
        };
        let mut args = Vec::new();
        for token in template {
            match token.as_str() {
                "{prompt}" if prompt.starts_with('-') => args.push(format!("\n{prompt}")),
                "{prompt}" => args.push(prompt.to_owned()),
                "{session}" => args.push(session.ok_or("missing session")?.to_owned()),
                "{model}" if !model.is_empty() => {
                    args.push(self.model_flag.clone().ok_or("model unsupported")?);
                    args.push(model.to_owned());
                }
                "{model}" => (),
                _ => args.push(token.clone()),
            }
        }
        Ok(args)
    }

    /// Resolve candidates for a local setup preview only. Never launch from PATH at run time.
    pub fn detect_installed(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path)
                .take(128)
                .filter(|d| crate::discovery::local_path(d))
            {
                for name in &self.detect {
                    let file = dir.join(format!("{}{}", name, std::env::consts::EXE_SUFFIX));
                    if self.matches_executable(&file) && !paths.contains(&file) {
                        paths.push(file);
                    }
                }
            }
        }
        paths
    }

    pub(crate) fn matches_executable(&self, file: &Path) -> bool {
        if !crate::discovery::local_path(file) || !file.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !file
                .metadata()
                .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            {
                return false;
            }
        }
        let Some(actual) = file.file_name().and_then(|s| s.to_str()) else {
            return false;
        };
        self.detect.iter().any(|name| {
            if cfg!(windows) {
                actual.eq_ignore_ascii_case(&format!("{name}.exe"))
            } else {
                actual == name
            }
        })
    }

    pub(crate) fn uses_acp(&self) -> bool {
        self.output.format == Format::Acp
    }

    pub fn decode(&self, stdout: &str, status: i32) -> Check<Reply> {
        if self.uses_acp() {
            if status != 0 || stdout.len() > 2 * 1024 * 1024 {
                return Err("ACP process failed");
            }
            let mut input = stdout.as_bytes();
            let text = crate::acp::exchange(
                &mut input,
                &mut std::io::sink(),
                Path::new("workspace"),
                "fixture",
            )?;
            if !input.is_empty() {
                return Err("trailing ACP data");
            }
            return Ok(Reply {
                text,
                session: None,
            });
        }
        let mut parser = self.decoder();
        parser.push(stdout.as_bytes())?;
        parser.finish(status)
    }

    pub(crate) fn decoder(&self) -> Decoder<'_> {
        Decoder {
            spec: self,
            buf: Vec::new(),
            bytes: 0,
            text: None,
            session: None,
            success: self.output.success.is_empty(),
            records: 0,
        }
    }

    pub(crate) fn is_offline(&self) -> bool {
        self.mode == Execution::Offline
    }
    /// Only the native Windows sandbox implements offline execution. An
    /// adapter's manifest is never sufficient to enable a live CLI.
    pub(crate) fn execution(&self) -> Execution {
        if cfg!(windows) {
            self.mode
        } else {
            Execution::Manual
        }
    }
    pub(crate) fn timeout_ms(&self) -> u64 {
        self.timeout_ms.unwrap_or(120_000)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Execution {
    #[default]
    Manual,
    Offline,
}

impl Execution {
    /// Common host facts for every adapter card. Neither a detection result
    /// nor an access grant nor a preview is an instruction to launch a process.
    pub(crate) fn describe(self, card: &mut Value) {
        use serde_json::json;
        card["mode"] = json!(self);
        card["can_execute"] = json!(false);
        card["external_submitted"] = json!(false);
        card["network"] = json!(false);
        match self {
            Self::Manual => {
                card["billing"] = json!("unknown");
                card["cost"] = Value::Null;
                card["max_calls"] = json!(0);
                card["requires_reply"] = json!(true);
                card["warning"] = json!("宿主不会代发。自行交给外部工具可能联网或计费。");
            }
            Self::Offline => {
                card["billing"] = json!("isolated");
                card["cost"] = json!(0);
                card["requires_reply"] = json!(false);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    InvalidInput,
    TurnLimit,
    LoginRequired,
    Unavailable,
}
impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::InvalidInput => "CLI 拒绝输入",
            Self::TurnLimit => "CLI 轮次已达上限",
            Self::LoginRequired => "CLI 需要登录",
            Self::Unavailable => "CLI 不可用",
        }
    }
}

pub(crate) struct Decoder<'a> {
    spec: &'a CliSpec,
    buf: Vec<u8>,
    bytes: usize,
    text: Option<String>,
    session: Option<String>,
    success: bool,
    pub(crate) records: usize,
}

impl Decoder<'_> {
    /// Process complete JSONL records immediately, including split UTF-8. Nothing
    /// is committed to the host until the final status and session match.
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Check<()> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .ok_or("CLI output limit")?;
        if self.bytes > 2 * 1024 * 1024 {
            return Err("CLI output limit");
        }
        if self.spec.output.format != Format::Jsonl {
            self.buf.extend_from_slice(bytes);
            return Ok(());
        }
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            if self.buf.len() + part.len() > 512 * 1024 {
                return Err("CLI frame limit");
            }
            self.buf.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                self.flush_record()?;
            }
        }
        Ok(())
    }

    fn flush_record(&mut self) -> Check<()> {
        let bytes = std::mem::take(&mut self.buf);
        let line = std::str::from_utf8(&bytes).map_err(|_| "CLI invalid UTF-8")?;
        if line.trim().is_empty() {
            return Ok(());
        }
        self.records += 1;
        if self.records > 8192 {
            return Err("CLI record limit");
        }
        let out = &self.spec.output;
        let record: Value = serde_json::from_str(line).map_err(|_| "malformed CLI JSON")?;
        if !record.is_object()
            || record.get("error").is_some_and(nonempty)
            || out.failure.iter().any(|c| matches_fields(&record, c))
        {
            return Err("CLI reported failure");
        }
        if matches_fields(&record, &out.session_when) {
            for value in out
                .session
                .iter()
                .filter_map(|p| record.pointer(p))
                .filter(|v| !v.is_null())
            {
                let id = value
                    .as_str()
                    .filter(|s| valid_session(s))
                    .ok_or("invalid CLI session")?;
                if self.session.as_deref().is_some_and(|old| old != id) {
                    return Err("conflicting CLI sessions");
                }
                self.session = Some(id.to_string());
            }
        }
        if matches_fields(&record, &out.when)
            && !out
                .skip_nonempty
                .iter()
                .any(|p| record.pointer(p).is_some_and(nonempty))
        {
            if let Some(value) = out.text.as_deref().and_then(|p| record.pointer(p)) {
                let content = value.as_str().ok_or("invalid CLI message")?;
                if !content.trim().is_empty() {
                    self.text = Some(content.to_owned());
                }
            }
        }
        self.success |= matches_fields(&record, &out.success);
        Ok(())
    }

    pub(crate) fn finish(mut self, status: i32) -> Check<Reply> {
        if status != 0 {
            return Err(self
                .spec
                .exit_map
                .get(&status.to_string())
                .map(|f| f.message())
                .unwrap_or("CLI 非正常退出"));
        }
        match self.spec.output.format {
            Format::Acp => return Err("ACP requires the bidirectional transport"),
            Format::Text => {
                self.text = Some(
                    std::str::from_utf8(&self.buf)
                        .map_err(|_| "CLI invalid UTF-8")?
                        .trim_end_matches(['\r', '\n'])
                        .to_string(),
                );
            }
            Format::Json | Format::Jsonl => self.flush_record()?,
        }
        if !self.success {
            return Err("CLI completion missing");
        }
        let text = self
            .text
            .filter(|s| !s.trim().is_empty() && !s.contains(['\0', '\u{1b}']))
            .ok_or("empty CLI reply")?;
        Ok(Reply {
            text,
            session: self.session,
        })
    }
}

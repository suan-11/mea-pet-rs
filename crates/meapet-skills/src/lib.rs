//! Skill v1 host. Only typed, bounded batches cross the worker boundary.
//! Skill packages never supply grants, validators, a program or a path.
mod catalog;
mod generation;
mod isolate;
mod service;
mod validation;
mod workflow;
mod rows;
pub use catalog::conversation_contracts;
pub use generation::{recipe, Author};
pub use service::{ReusePlan, SkillHost};
pub use validation::Contract;
pub use workflow::{worker_main, Kind, Skill};

use sha2::{Digest, Sha256};
type Result<T> = std::result::Result<T, String>;
const MAX_PACKAGE: usize = 64 * 1024;
const MAX_BATCH: usize = 32 * 1024;
const MAX_WIRE: usize = 192 * 1024;
const VERSION: &str = concat!(
    "skill-v1/host-",
    env!("CARGO_PKG_VERSION"),
    "/checks-1/rhai-1.28.0"
);

fn digest(raw: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(raw))
}
fn nonce() -> Result<String> {
    let mut token = [0_u8; 24];
    getrandom::fill(&mut token).map_err(|_| "无法生成任务编号")?;
    Ok(digest(token))
}
fn id_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 48
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
}

#[derive(Clone, Copy)]
pub struct OfflineCommand<'a> {
    pub program: &'a std::path::Path,
    pub sha256: &'a str,
    pub args: &'a [String],
    pub input: &'a [u8],
    pub deadline: std::time::Instant,
    pub cancel: &'a std::sync::atomic::AtomicBool,
}

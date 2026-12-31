//! Private JSON protocol shared with tools/meapet-gsv. Sent over stdin so the
//! OS process list doesn't expose chat content or custom reference transcripts.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub model: PathBuf,
    pub reference: PathBuf,
    pub prompt: String,
    pub reference_language: String,
    pub language: String,
    pub top_k: u32,
    pub top_p: f32,
    pub temperature: f32,
    pub seed: u64,
    pub check: Option<MandarinCheck>,
    pub jobs: Vec<Job>,
}

#[derive(PartialEq, Serialize, Deserialize)]
pub struct MandarinCheck {
    pub library: PathBuf,
    pub recognizer: PathBuf,
    /// Enables the Mandarin semantic decoder pair on a failed readback.
    /// The desktop never supplies it for a custom voice.
    pub alternate: Option<Reference>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    pub audio: PathBuf,
    pub prompt: String,
    pub language: String,
}

#[derive(PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub text: String,
    pub output: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<ReferenceChange>,
}

/// Only used with a worker that acknowledged packaged reference switching.
/// Both decoders change together, never just the primary or the backup.
#[derive(PartialEq, Serialize, Deserialize)]
pub struct ReferenceChange {
    pub primary: Reference,
    pub alternate: Reference,
}

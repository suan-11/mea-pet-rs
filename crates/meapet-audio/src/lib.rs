//! Headless audio playback, real-time volume control, and echo-gating for MeaPet.
//!
//! Built on `rodio` (`cpal` backend: Windows WASAPI, Linux ALSA/PipeWire) with strictly
//! zero window, graphics, or WebView dependencies.

use std::error::Error;
use std::fmt;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rodio::buffer::SamplesBuffer;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::{Decoder, OutputStream, Sink};
use serde::{Deserialize, Serialize};

/// Default post-playback echo-gating hangover duration in milliseconds.
pub const DEFAULT_ECHO_HANGOVER_MS: u64 = 150;

/// Extra display cushion added to spoken audio duration for speech bubbles (`HANDOFF.md` §4.3).
pub const BUBBLE_AUDIO_PADDING_MS: u64 = 500;

/// Computes speech-bubble display duration per `HANDOFF.md`:
/// `max(min_bubble_ms, audio_duration_ms + 500)`.
pub const fn bubble_duration_ms(audio_duration_ms: u64, min_bubble_ms: u64) -> u64 {
    let padded = audio_duration_ms.saturating_add(BUBBLE_AUDIO_PADDING_MS);
    if min_bubble_ms > padded {
        min_bubble_ms
    } else {
        padded
    }
}

/// Normalizes a `0..=100` percentage to a clamped `0.0..=1.0` linear gain.
pub fn volume_percent_to_gain(percent: u8) -> f32 {
    (percent.min(100) as f32) / 100.0
}

/// Clamps any `f32` volume (treating NaN as `0.0`) to `0.0..=1.0`.
pub fn clamp_volume_gain(gain: f32) -> f32 {
    if !gain.is_finite() {
        0.0
    } else {
        gain.clamp(0.0, 1.0)
    }
}

/// Converts a `0.0..=1.0` gain back to a rounded `0..=100` percentage.
pub fn gain_to_volume_percent(gain: f32) -> u8 {
    (clamp_volume_gain(gain) * 100.0).round() as u8
}

/// Honest output-device probe status for `--doctor --doctor-format json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AudioOutputStatus {
    Ready { device_name: String },
    NoOutputDevice,
    InitFailed { reason: String },
}

/// Diagnostics snapshot returned by [`probe_audio_output`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDiagnostics {
    pub backend: String,
    pub status: AudioOutputStatus,
}

fn current_backend_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "wasapi"
    }
    #[cfg(target_os = "linux")]
    {
        "alsa/pipewire"
    }
    #[cfg(target_os = "macos")]
    {
        "coreaudio"
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        "cpal"
    }
}

/// Probes the default audio output device and verifies stream creation.
///
/// Clearly distinguishes `Ready { device_name }`, `NoOutputDevice`, and `InitFailed { reason }`.
pub fn probe_audio_output() -> AudioDiagnostics {
    let backend = current_backend_name().to_string();
    let host = rodio::cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return AudioDiagnostics {
            backend,
            status: AudioOutputStatus::NoOutputDevice,
        };
    };
    let device_name = device
        .name()
        .unwrap_or_else(|_| "unknown-output-device".to_string());

    match OutputStream::try_default() {
        Ok((_stream, _handle)) => AudioDiagnostics {
            backend,
            status: AudioOutputStatus::Ready { device_name },
        },
        Err(err) => AudioDiagnostics {
            backend,
            status: AudioOutputStatus::InitFailed {
                reason: format!("{device_name}: {err}"),
            },
        },
    }
}

/// Errors returned by [`AudioPlayer`] and WAV/PCM helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioError {
    NoOutputDevice,
    InitFailed(String),
    DecodeFailed(String),
    InvalidPcm(String),
    WorkerUnavailable,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::NoOutputDevice => write!(f, "no default audio output device found"),
            AudioError::InitFailed(msg) => write!(f, "audio output initialization failed: {msg}"),
            AudioError::DecodeFailed(msg) => write!(f, "WAV decode failed: {msg}"),
            AudioError::InvalidPcm(msg) => write!(f, "invalid PCM buffer: {msg}"),
            AudioError::WorkerUnavailable => write!(f, "audio playback worker thread stopped"),
        }
    }
}

impl Error for AudioError {}

/// Parses a RIFF/WAVE byte slice to compute exact audio duration in milliseconds.
pub fn parse_wav_duration_ms(wav_bytes: &[u8]) -> Result<u64, AudioError> {
    Ok(parse_wav_info(wav_bytes)?.duration_ms)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Total interleaved samples, excluding RIFF metadata and padding.
    pub num_samples: usize,
    pub duration_ms: u64,
}

/// Read PCM and IEEE-float WAV headers, including optional fact/LIST chunks.
pub fn parse_wav_info(wav_bytes: &[u8]) -> Result<WavInfo, AudioError> {
    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return Err(AudioError::DecodeFailed(
            "not a valid RIFF/WAVE header".to_string(),
        ));
    }

    let mut offset = 12usize;
    let mut format = None;
    let mut data_size: Option<u32> = None;

    while offset + 8 <= wav_bytes.len() {
        let chunk_id = &wav_bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            wav_bytes[offset + 4],
            wav_bytes[offset + 5],
            wav_bytes[offset + 6],
            wav_bytes[offset + 7],
        ]) as usize;
        let payload_start = offset + 8;
        let payload_end = payload_start
            .checked_add(chunk_size)
            .filter(|&end| end <= wav_bytes.len())
            .ok_or_else(|| AudioError::DecodeFailed("truncated WAV chunk".into()))?;

        if chunk_id == b"fmt " {
            if payload_end - payload_start < 16 {
                return Err(AudioError::DecodeFailed(
                    "WAV fmt chunk shorter than 16 bytes".to_string(),
                ));
            }
            let fmt = &wav_bytes[payload_start..payload_end];
            let tag = u16::from_le_bytes([fmt[0], fmt[1]]);
            let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
            let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
            let align = u16::from_le_bytes([fmt[12], fmt[13]]);
            let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
            if !matches!(tag, 1 | 3 | 0xfffe)
                || channels == 0
                || rate == 0
                || align == 0
                || bits == 0
                || channels.checked_mul(bits.div_ceil(8)) != Some(align)
            {
                return Err(AudioError::DecodeFailed(
                    "invalid or unsupported WAV format".into(),
                ));
            }
            format = Some((channels, rate, usize::from(align)));
        } else if chunk_id == b"data" {
            data_size = Some(chunk_size as u32);
        }
        if format.is_some() && data_size.is_some() {
            break;
        }

        // RIFF chunks are 2-byte aligned.
        let padded = chunk_size.saturating_add(chunk_size & 1);
        let next = payload_start.saturating_add(padded);
        if next <= offset {
            break;
        }
        offset = next;
    }

    let (channels, sample_rate, align) =
        format.ok_or_else(|| AudioError::DecodeFailed("WAV missing format".into()))?;
    let bytes =
        data_size.ok_or_else(|| AudioError::DecodeFailed("WAV missing data".into()))? as usize;
    if bytes == 0 || !bytes.is_multiple_of(align) {
        return Err(AudioError::DecodeFailed(
            "empty or incomplete WAV frames".into(),
        ));
    }
    let frames = bytes / align;
    Ok(WavInfo {
        channels,
        sample_rate,
        num_samples: frames * usize::from(channels),
        duration_ms: frames as u64 * 1000 / u64::from(sample_rate),
    })
}

/// Generates a gentle 16-bit mono PCM WAV sine wave with short fade-in/fade-out edges.
pub fn generate_sine_wav(
    freq_hz: f32,
    duration_ms: u64,
    sample_rate: u32,
    amplitude: f32,
) -> Vec<u8> {
    let sample_rate = sample_rate.max(8_000);
    let amp = clamp_volume_gain(amplitude);
    let num_samples = ((sample_rate as u64).saturating_mul(duration_ms) / 1000) as usize;
    let fade_samples = ((sample_rate as usize) / 100).min(num_samples / 2); // 10 ms fade
    let data_bytes = (num_samples * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte_rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block_align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits_per_sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let two_pi_f = std::f32::consts::TAU * freq_hz / (sample_rate as f32);
    for i in 0..num_samples {
        let mut env = 1.0f32;
        if fade_samples > 0 {
            if i < fade_samples {
                env = (i as f32) / (fade_samples as f32);
            } else if i + fade_samples >= num_samples {
                env = ((num_samples - 1 - i) as f32) / (fade_samples as f32);
            }
        }
        let sample = ((i as f32) * two_pi_f).sin() * amp * env;
        let q = (sample * i16::MAX as f32)
            .round()
            .clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

struct EchoGateInner {
    epoch: Instant,
    playing: Arc<AtomicBool>,
    hangover_ms: AtomicU64,
    hangover_until_ms: AtomicU64,
}

/// Shareable lock-free echo-gating handle for VAD/KWS suppression during & shortly after TTS playback.
#[derive(Clone)]
pub struct EchoGate {
    inner: Arc<EchoGateInner>,
}

impl fmt::Debug for EchoGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EchoGate")
            .field("actively_playing", &self.is_actively_playing())
            .field("gated", &self.is_gated())
            .field("hangover_ms", &self.hangover_ms())
            .finish()
    }
}

impl EchoGate {
    /// Creates a new echo gate with the specified post-playback hangover duration in ms.
    pub fn new(hangover_ms: u64) -> Self {
        Self {
            inner: Arc::new(EchoGateInner {
                epoch: Instant::now(),
                playing: Arc::new(AtomicBool::new(false)),
                hangover_ms: AtomicU64::new(hangover_ms),
                hangover_until_ms: AtomicU64::new(0),
            }),
        }
    }

    fn now_ms(&self) -> u64 {
        self.inner.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    /// Returns the configured post-playback hangover duration in ms.
    pub fn hangover_ms(&self) -> u64 {
        self.inner.hangover_ms.load(Ordering::Acquire)
    }

    /// Updates the post-playback hangover duration in ms.
    pub fn set_hangover_ms(&self, hangover_ms: u64) {
        self.inner.hangover_ms.store(hangover_ms, Ordering::Release);
    }

    /// Marks playback as actively running (clears any previous hangover deadline).
    pub fn begin_playback(&self) {
        self.inner.hangover_until_ms.store(0, Ordering::Release);
        self.inner.playing.store(true, Ordering::Release);
    }

    /// Marks natural playback completion and arms the post-playback hangover window.
    pub fn finish_playback(&self) {
        let hangover = self.inner.hangover_ms.load(Ordering::Acquire);
        let until = if hangover > 0 {
            self.now_ms().saturating_add(hangover)
        } else {
            0
        };
        self.inner.hangover_until_ms.store(until, Ordering::Release);
        self.inner.playing.store(false, Ordering::Release);
    }

    /// Immediately clears active playback AND any hangover window (used on explicit `stop()`).
    pub fn stop_immediately(&self) {
        self.inner.hangover_until_ms.store(0, Ordering::Release);
        self.inner.playing.store(false, Ordering::Release);
    }

    /// Returns `true` strictly while audio is actively playing through the sink.
    pub fn is_actively_playing(&self) -> bool {
        self.inner.playing.load(Ordering::Acquire)
    }

    /// Returns `true` during active playback OR within the post-playback hangover window.
    pub fn is_gated(&self) -> bool {
        if self.inner.playing.load(Ordering::Acquire) {
            return true;
        }
        let until = self.inner.hangover_until_ms.load(Ordering::Acquire);
        until > 0 && self.now_ms() < until
    }

    /// Returns the raw `Arc<AtomicBool>` active-playback flag for lightweight polling.
    pub fn playing_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.inner.playing)
    }
}

enum AudioCmd {
    PlayWav {
        bytes: Vec<u8>,
        reply: mpsc::Sender<Result<u64, AudioError>>,
    },
    PlayPcmF32 {
        samples: Vec<f32>,
        channels: u16,
        sample_rate: u32,
        reply: mpsc::Sender<Result<u64, AudioError>>,
    },
    PlayPcmI16 {
        samples: Vec<i16>,
        channels: u16,
        sample_rate: u32,
        reply: mpsc::Sender<Result<u64, AudioError>>,
    },
    SetVolume(f32),
    Stop {
        reply: mpsc::Sender<()>,
    },
    Shutdown,
}

/// Thread-safe audio player backed by a dedicated `rodio` worker thread.
///
/// Supports WAV and raw PCM playback, real-time 0–100% mid-playback volume updates,
/// immediate `stop()` interruption, and lock-free [`EchoGate`] state tracking.
pub struct AudioPlayer {
    device_name: String,
    tx: mpsc::Sender<AudioCmd>,
    volume_bits: Arc<AtomicU32>,
    echo_gate: EchoGate,
    worker: Option<JoinHandle<()>>,
}

impl AudioPlayer {
    /// Creates an `AudioPlayer` on the default output device with [`DEFAULT_ECHO_HANGOVER_MS`].
    pub fn new() -> Result<Self, AudioError> {
        Self::with_hangover_ms(DEFAULT_ECHO_HANGOVER_MS)
    }

    /// Creates an `AudioPlayer` with a custom post-playback echo-gating hangover duration.
    pub fn with_hangover_ms(hangover_ms: u64) -> Result<Self, AudioError> {
        let host = rodio::cpal::default_host();
        let Some(device) = host.default_output_device() else {
            return Err(AudioError::NoOutputDevice);
        };
        let device_name = device
            .name()
            .unwrap_or_else(|_| "unknown-output-device".to_string());

        let (tx, rx) = mpsc::channel::<AudioCmd>();
        let (init_tx, init_rx) = mpsc::channel::<Result<(), AudioError>>();
        let volume_bits = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let echo_gate = EchoGate::new(hangover_ms);

        let w_vol = Arc::clone(&volume_bits);
        let w_gate = echo_gate.clone();
        let worker = thread::Builder::new()
            .name("meapet-audio-worker".to_string())
            .spawn(move || {
                run_audio_worker(rx, init_tx, w_vol, w_gate);
            })
            .map_err(|e| AudioError::InitFailed(format!("spawn audio worker failed: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                device_name,
                tx,
                volume_bits,
                echo_gate,
                worker: Some(worker),
            }),
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(AudioError::WorkerUnavailable)
            }
        }
    }

    /// Returns the name of the active audio output device.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Plays in-memory WAV bytes (interrupting any previous playback).
    /// Returns the parsed audio duration in milliseconds.
    pub fn play_wav_bytes(&self, wav_bytes: Vec<u8>) -> Result<u64, AudioError> {
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(AudioCmd::PlayWav {
                bytes: wav_bytes,
                reply,
            })
            .map_err(|_| AudioError::WorkerUnavailable)?;
        rx.recv().map_err(|_| AudioError::WorkerUnavailable)?
    }

    /// Plays interleaved `f32` PCM samples (`-1.0..=1.0`).
    /// Returns computed duration in milliseconds.
    pub fn play_pcm_f32(
        &self,
        samples: Vec<f32>,
        channels: u16,
        sample_rate: u32,
    ) -> Result<u64, AudioError> {
        validate_pcm(samples.len(), channels, sample_rate)?;
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(AudioCmd::PlayPcmF32 {
                samples,
                channels,
                sample_rate,
                reply,
            })
            .map_err(|_| AudioError::WorkerUnavailable)?;
        rx.recv().map_err(|_| AudioError::WorkerUnavailable)?
    }

    /// Plays interleaved `i16` PCM samples.
    /// Returns computed duration in milliseconds.
    pub fn play_pcm_i16(
        &self,
        samples: Vec<i16>,
        channels: u16,
        sample_rate: u32,
    ) -> Result<u64, AudioError> {
        validate_pcm(samples.len(), channels, sample_rate)?;
        let (reply, rx) = mpsc::channel();
        self.tx
            .send(AudioCmd::PlayPcmI16 {
                samples,
                channels,
                sample_rate,
                reply,
            })
            .map_err(|_| AudioError::WorkerUnavailable)?;
        rx.recv().map_err(|_| AudioError::WorkerUnavailable)?
    }

    /// Sets volume as `0..=100` percent, dynamically updating any active `rodio::Sink`.
    pub fn set_volume_percent(&self, percent: u8) {
        self.set_volume(volume_percent_to_gain(percent));
    }

    /// Sets linear volume gain (`0.0..=1.0`), dynamically updating any active `rodio::Sink`.
    pub fn set_volume(&self, volume: f32) {
        let clamped = clamp_volume_gain(volume);
        self.volume_bits.store(clamped.to_bits(), Ordering::Release);
        let _ = self.tx.send(AudioCmd::SetVolume(clamped));
    }

    /// Returns the current linear volume (`0.0..=1.0`).
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    /// Returns the current volume percentage (`0..=100`).
    pub fn volume_percent(&self) -> u8 {
        gain_to_volume_percent(self.volume())
    }

    /// Immediately stops active playback and clears the echo gate.
    pub fn stop(&self) {
        let (reply, rx) = mpsc::channel();
        if self.tx.send(AudioCmd::Stop { reply }).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(1));
        } else {
            self.echo_gate.stop_immediately();
        }
    }

    /// Returns `true` while audio is actively playing.
    pub fn is_playing(&self) -> bool {
        self.echo_gate.is_actively_playing()
    }

    /// Returns `true` during playback or within the post-playback echo hangover window.
    pub fn is_echo_gated(&self) -> bool {
        self.echo_gate.is_gated()
    }

    /// Clones the lock-free [`EchoGate`] handle for VAD/KWS integration.
    pub fn echo_gate(&self) -> EchoGate {
        self.echo_gate.clone()
    }

    /// Returns the raw `Arc<AtomicBool>` active-playback flag.
    pub fn playing_flag(&self) -> Arc<AtomicBool> {
        self.echo_gate.playing_flag()
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        let _ = self.tx.send(AudioCmd::Shutdown);
        if let Some(jh) = self.worker.take() {
            let _ = jh.join();
        }
        self.echo_gate.stop_immediately();
    }
}

fn validate_pcm(sample_count: usize, channels: u16, sample_rate: u32) -> Result<u64, AudioError> {
    if channels == 0 {
        return Err(AudioError::InvalidPcm("channels must be > 0".to_string()));
    }
    if sample_rate == 0 {
        return Err(AudioError::InvalidPcm(
            "sample_rate must be > 0".to_string(),
        ));
    }
    if sample_count == 0 {
        return Err(AudioError::InvalidPcm(
            "PCM sample buffer is empty".to_string(),
        ));
    }
    let ch = channels as usize;
    if !sample_count.is_multiple_of(ch) {
        return Err(AudioError::InvalidPcm(format!(
            "sample count {sample_count} is not a multiple of channels {channels}"
        )));
    }
    let frames = (sample_count / ch) as u64;
    Ok(frames.saturating_mul(1000) / (sample_rate as u64))
}

fn run_audio_worker(
    rx: mpsc::Receiver<AudioCmd>,
    init_tx: mpsc::Sender<Result<(), AudioError>>,
    volume_bits: Arc<AtomicU32>,
    echo_gate: EchoGate,
) {
    let (_stream, stream_handle) = match OutputStream::try_default() {
        Ok(pair) => pair,
        Err(err) => {
            let _ = init_tx.send(Err(AudioError::InitFailed(err.to_string())));
            return;
        }
    };
    let _ = init_tx.send(Ok(()));

    let mut active_sink: Option<Sink> = None;

    loop {
        let cmd = if active_sink.is_some() {
            match rx.recv_timeout(Duration::from_millis(15)) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(cmd) = cmd {
            match cmd {
                AudioCmd::PlayWav { bytes, reply } => {
                    if let Some(old) = active_sink.take() {
                        old.stop();
                    }
                    let duration_ms = match parse_wav_duration_ms(&bytes) {
                        Ok(ms) => ms,
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(e));
                            continue;
                        }
                    };
                    let decoder = match Decoder::new_wav(Cursor::new(bytes)) {
                        Ok(d) => d,
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(AudioError::DecodeFailed(e.to_string())));
                            continue;
                        }
                    };
                    match Sink::try_new(&stream_handle) {
                        Ok(sink) => {
                            let vol = f32::from_bits(volume_bits.load(Ordering::Acquire));
                            sink.set_volume(vol);
                            echo_gate.begin_playback();
                            sink.append(decoder);
                            active_sink = Some(sink);
                            let _ = reply.send(Ok(duration_ms));
                        }
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(AudioError::InitFailed(e.to_string())));
                        }
                    }
                }
                AudioCmd::PlayPcmF32 {
                    samples,
                    channels,
                    sample_rate,
                    reply,
                } => {
                    if let Some(old) = active_sink.take() {
                        old.stop();
                    }
                    let duration_ms = match validate_pcm(samples.len(), channels, sample_rate) {
                        Ok(ms) => ms,
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(e));
                            continue;
                        }
                    };
                    match Sink::try_new(&stream_handle) {
                        Ok(sink) => {
                            let vol = f32::from_bits(volume_bits.load(Ordering::Acquire));
                            sink.set_volume(vol);
                            echo_gate.begin_playback();
                            sink.append(SamplesBuffer::new(channels, sample_rate, samples));
                            active_sink = Some(sink);
                            let _ = reply.send(Ok(duration_ms));
                        }
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(AudioError::InitFailed(e.to_string())));
                        }
                    }
                }
                AudioCmd::PlayPcmI16 {
                    samples,
                    channels,
                    sample_rate,
                    reply,
                } => {
                    if let Some(old) = active_sink.take() {
                        old.stop();
                    }
                    let duration_ms = match validate_pcm(samples.len(), channels, sample_rate) {
                        Ok(ms) => ms,
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(e));
                            continue;
                        }
                    };
                    match Sink::try_new(&stream_handle) {
                        Ok(sink) => {
                            let vol = f32::from_bits(volume_bits.load(Ordering::Acquire));
                            sink.set_volume(vol);
                            echo_gate.begin_playback();
                            sink.append(SamplesBuffer::new(channels, sample_rate, samples));
                            active_sink = Some(sink);
                            let _ = reply.send(Ok(duration_ms));
                        }
                        Err(e) => {
                            echo_gate.stop_immediately();
                            let _ = reply.send(Err(AudioError::InitFailed(e.to_string())));
                        }
                    }
                }
                AudioCmd::SetVolume(vol) => {
                    if let Some(sink) = &active_sink {
                        sink.set_volume(vol);
                    }
                }
                AudioCmd::Stop { reply } => {
                    if let Some(sink) = active_sink.take() {
                        sink.stop();
                    }
                    echo_gate.stop_immediately();
                    let _ = reply.send(());
                }
                AudioCmd::Shutdown => {
                    if let Some(sink) = active_sink.take() {
                        sink.stop();
                    }
                    echo_gate.stop_immediately();
                    break;
                }
            }
        }

        if let Some(sink) = &active_sink {
            if sink.empty() {
                active_sink = None;
                echo_gate.finish_playback();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_clamping_handles_bounds_and_nan() {
        assert_eq!(volume_percent_to_gain(0), 0.0);
        assert_eq!(volume_percent_to_gain(50), 0.5);
        assert_eq!(volume_percent_to_gain(100), 1.0);
        assert_eq!(volume_percent_to_gain(255), 1.0);

        assert_eq!(clamp_volume_gain(-0.5), 0.0);
        assert_eq!(clamp_volume_gain(1.8), 1.0);
        assert_eq!(clamp_volume_gain(f32::NAN), 0.0);
        assert_eq!(clamp_volume_gain(f32::INFINITY), 0.0);

        assert_eq!(gain_to_volume_percent(0.0), 0);
        assert_eq!(gain_to_volume_percent(0.25), 25);
        assert_eq!(gain_to_volume_percent(1.0), 100);
        assert_eq!(gain_to_volume_percent(2.0), 100);
    }

    #[test]
    fn bubble_duration_formula_matches_handoff_contract() {
        assert_eq!(bubble_duration_ms(0, 2000), 2000);
        assert_eq!(bubble_duration_ms(1200, 2000), 2000);
        assert_eq!(bubble_duration_ms(1500, 2000), 2000);
        assert_eq!(bubble_duration_ms(2200, 2000), 2700);
        assert_eq!(bubble_duration_ms(u64::MAX, 2000), u64::MAX);
    }

    #[test]
    fn wav_header_and_duration_parsing_matches_generated_sine() {
        let wav = generate_sine_wav(440.0, 600, 24_000, 0.1);
        assert_eq!(parse_wav_duration_ms(&wav).unwrap(), 600);

        let wav2 = generate_sine_wav(220.0, 1250, 44_100, 0.05);
        assert_eq!(parse_wav_duration_ms(&wav2).unwrap(), 1250);

        assert!(matches!(
            parse_wav_duration_ms(b"not a wav"),
            Err(AudioError::DecodeFailed(_))
        ));
    }

    #[test]
    fn echo_gate_transitions_playback_hangover_and_immediate_stop() {
        let gate = EchoGate::new(80);
        assert!(!gate.is_actively_playing());
        assert!(!gate.is_gated());

        gate.begin_playback();
        assert!(gate.is_actively_playing());
        assert!(gate.is_gated());
        assert!(gate.playing_flag().load(Ordering::Acquire));

        gate.finish_playback();
        assert!(!gate.is_actively_playing());
        assert!(
            gate.is_gated(),
            "echo gate must remain active during hangover"
        );

        thread::sleep(Duration::from_millis(110));
        assert!(
            !gate.is_gated(),
            "echo gate must clear after hangover elapses"
        );

        gate.begin_playback();
        gate.stop_immediately();
        assert!(!gate.is_actively_playing());
        assert!(
            !gate.is_gated(),
            "explicit stop must clear hangover immediately"
        );
    }

    #[test]
    fn live_audio_probe_and_playback_volume_sweep_and_stop() {
        let diag = probe_audio_output();
        println!(
            "[meapet-audio] probe_audio_output: {}",
            serde_json::to_string(&diag).unwrap()
        );
        let AudioOutputStatus::Ready { device_name } = diag.status else {
            // Honest skip on headless CI without audio hardware; on this Windows dev box
            // we expect a real output device.
            println!("[meapet-audio] no audio device available; skipping live playback assertion");
            return;
        };

        let player = AudioPlayer::with_hangover_ms(100).expect("AudioPlayer::with_hangover_ms");
        assert_eq!(player.device_name(), device_name);
        assert!(!player.is_playing());
        assert!(!player.is_echo_gated());

        // Play a gentle 500 ms sine wave and sweep volume 0% -> 25% -> 60% -> 100% -> 10% mid-playback.
        let wav = generate_sine_wav(440.0, 500, 24_000, 0.05);
        player.set_volume_percent(0);
        let dur = player.play_wav_bytes(wav).expect("play_wav_bytes");
        assert_eq!(dur, 500);
        assert!(player.is_playing());
        assert!(player.is_echo_gated());

        for pct in [0u8, 25, 60, 100, 10] {
            player.set_volume_percent(pct);
            assert_eq!(player.volume_percent(), pct);
            thread::sleep(Duration::from_millis(60));
        }
        assert!(player.is_playing(), "should still be playing mid-clip");

        // Wait for natural completion + 100 ms hangover.
        let deadline = Instant::now() + Duration::from_secs(2);
        while player.is_playing() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!player.is_playing(), "playback should complete naturally");
        assert!(
            player.is_echo_gated(),
            "hangover should keep echo gate true"
        );

        thread::sleep(Duration::from_millis(140));
        assert!(
            !player.is_echo_gated(),
            "echo gate should release after hangover"
        );

        // Verify immediate stop() interruption latency on a longer clip.
        let long_wav = generate_sine_wav(330.0, 1500, 24_000, 0.04);
        player.set_volume_percent(10);
        player.play_wav_bytes(long_wav).expect("play long wav");
        thread::sleep(Duration::from_millis(80));
        assert!(player.is_playing());

        let stop_t0 = Instant::now();
        player.stop();
        let stop_ms = stop_t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!player.is_playing());
        assert!(!player.is_echo_gated());
        println!(
            "[meapet-audio] live rodio test OK: device={device_name:?}, stop_latency={stop_ms:.3} ms"
        );
        assert!(stop_ms < 200.0, "stop() took too long: {stop_ms:.3} ms");
    }
}

//! Live microphone capture + EchoGate + VAD/Toggle segmentation + ASR transcription pipeline
//! (Phase 3B).
//!
//! Strictly headless: exposes both a deterministic [`VoicePipelineProcessor`] (for unit/E2E tests
//! without physical microphones) and [`LiveVoiceSession`] backed by `cpal` real-time audio input.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, StreamTrait};
use meapet_audio::EchoGate;
use meapet_config::VoiceInputConfig;

use crate::asr::{resample_linear, AsrBackend, MIN_ASR_SAMPLES_16K};
use crate::vad::{build_vad_backend, VadSegmenter, VOICE_VAD_SAMPLE_RATE};

/// High-level voice input events emitted to `meapet-core` / desktop bubbles / panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoicePipelineEvent {
    StateChanged {
        state: String,
        detail: String,
    },
    TranscriptReady {
        text: String,
        auto_send: bool,
    },
    Error {
        safe_message: String,
    },
}

/// Pure stateful voice processing core (`cpal` or synthetic PCM -> EchoGate -> VAD/Toggle -> ASR).
pub struct VoicePipelineProcessor {
    hands_free: bool,
    auto_send: bool,
    echo_gate: Option<EchoGate>,
    vad: VadSegmenter,
    manual_recording: bool,
    manual_buf: Vec<f32>,
    asr: Arc<dyn AsrBackend>,
}

impl VoicePipelineProcessor {
    pub fn new(
        hands_free: bool,
        auto_send: bool,
        echo_gate: Option<EchoGate>,
        vad: VadSegmenter,
        asr: Arc<dyn AsrBackend>,
    ) -> Self {
        Self {
            hands_free,
            auto_send,
            echo_gate,
            vad,
            manual_recording: !hands_free,
            manual_buf: Vec::new(),
            asr,
        }
    }

    /// Feeds mono PCM samples at `sample_rate` through EchoGate -> VAD/buffer -> ASR.
    pub fn feed_mono_samples(&mut self, samples: &[f32], sample_rate: u32) -> Vec<VoicePipelineEvent> {
        let pcm16k = resample_linear(samples, sample_rate, VOICE_VAD_SAMPLE_RATE);
        if pcm16k.is_empty() {
            return Vec::new();
        }
        if self.hands_free {
            let segments = self.vad.feed_samples(&pcm16k);
            let mut events = Vec::new();
            for seg in segments {
                self.transcribe_segment(&seg, &mut events);
            }
            events
        } else {
            // Toggle / PTT mode: still drop frames while TTS is playing (EchoGate invariant).
            if self.echo_gate.as_ref().is_some_and(EchoGate::is_gated) {
                return Vec::new();
            }
            if self.manual_recording {
                // Cap single manual utterance at 30 seconds (480,000 samples) to bound RAM.
                let cap = (VOICE_VAD_SAMPLE_RATE as usize) * 30;
                if self.manual_buf.len() < cap {
                    let take = (cap - self.manual_buf.len()).min(pcm16k.len());
                    self.manual_buf.extend_from_slice(&pcm16k[..take]);
                }
            }
            Vec::new()
        }
    }

    /// Finalizes any buffered utterance (when toggle/PTT stops or session closes).
    pub fn finish_utterance(&mut self) -> Vec<VoicePipelineEvent> {
        let mut events = Vec::new();
        if self.hands_free {
            for seg in self.vad.flush() {
                self.transcribe_segment(&seg, &mut events);
            }
        } else {
            self.manual_recording = false;
            let buf = std::mem::take(&mut self.manual_buf);
            if buf.len() >= MIN_ASR_SAMPLES_16K {
                self.transcribe_segment(&buf, &mut events);
            }
        }
        events
    }

    fn transcribe_segment(&self, samples_16k: &[f32], out: &mut Vec<VoicePipelineEvent>) {
        if samples_16k.len() < MIN_ASR_SAMPLES_16K {
            return;
        }
        out.push(VoicePipelineEvent::StateChanged {
            state: "processing".to_string(),
            detail: "正在转写语音…".to_string(),
        });
        let result = if self.hands_free {
            self.asr.transcribe_vad_segment(samples_16k)
        } else {
            self.asr.transcribe(samples_16k, VOICE_VAD_SAMPLE_RATE)
        };
        match result {
            Ok(text) if !text.trim().is_empty() => {
                out.push(VoicePipelineEvent::TranscriptReady {
                    text: text.trim().to_string(),
                    auto_send: self.auto_send,
                });
                out.push(VoicePipelineEvent::StateChanged {
                    state: if self.hands_free { "listening" } else { "idle" }.to_string(),
                    detail: "转写完成".to_string(),
                });
            }
            Ok(_) => {
                out.push(VoicePipelineEvent::StateChanged {
                    state: if self.hands_free { "listening" } else { "idle" }.to_string(),
                    detail: "未识别到有效语音".to_string(),
                });
            }
            Err(err) => {
                out.push(VoicePipelineEvent::Error { safe_message: err });
                out.push(VoicePipelineEvent::StateChanged {
                    state: "idle".to_string(),
                    detail: "语音识别失败".to_string(),
                });
            }
        }
    }
}

/// Active live microphone capture session backed by `cpal` on a background thread.
pub struct LiveVoiceSession {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl LiveVoiceSession {
    /// Starts capturing from the configured (or default) `cpal` input device until stopped.
    pub fn start<F>(
        cfg: &VoiceInputConfig,
        echo_gate: Option<EchoGate>,
        asr: Arc<dyn AsrBackend>,
        on_event: F,
    ) -> Result<Self, String>
    where
        F: Fn(VoicePipelineEvent) + Send + Sync + 'static,
    {
        Self::start_with_mode(cfg, false, echo_gate, asr, on_event)
    }

    /// Starts capturing with an optional `force_manual_ptt` override (used by global Push-to-Talk
    /// so holding the hotkey always buffers until key release regardless of `cfg.mode`).
    pub fn start_with_mode<F>(
        cfg: &VoiceInputConfig,
        force_manual_ptt: bool,
        echo_gate: Option<EchoGate>,
        asr: Arc<dyn AsrBackend>,
        on_event: F,
    ) -> Result<Self, String>
    where
        F: Fn(VoicePipelineEvent) + Send + Sync + 'static,
    {
        let device = crate::devices::input_device(cfg)?;

        let supported = device
            .default_input_config()
            .map_err(|e| format!("无法读取麦克风默认采样配置: {e}"))?;
        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels().max(1) as usize;
        let sample_format = supported.sample_format();
        let stream_cfg: cpal::StreamConfig = supported.into();

        let hands_free = !force_manual_ptt && cfg.mode.eq_ignore_ascii_case("hands_free");
        let auto_send = cfg.auto_send;
        let explicit_lib = (!cfg.sherpa_library_path.trim().is_empty())
            .then(|| Path::new(cfg.sherpa_library_path.trim()));
        let (vad_backend, vad_kind) = build_vad_backend(explicit_lib, &cfg.vad);
        let vad = VadSegmenter::new(vad_backend, echo_gate.clone());
        let processor = Arc::new(Mutex::new(VoicePipelineProcessor::new(
            hands_free,
            auto_send,
            echo_gate,
            vad,
            asr,
        )));

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let cb = Arc::new(on_event);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let join = thread::Builder::new()
            .name("meapet-voice-capture".to_string())
            .spawn(move || {
                let (pcm_tx, pcm_rx) = mpsc::sync_channel::<Vec<f32>>(64);
                let err_cb = Arc::clone(&cb);
                let err_fn = move |err: cpal::StreamError| {
                    err_cb(VoicePipelineEvent::Error {
                        safe_message: format!("麦克风输入流中断: {err}"),
                    });
                };

                let stream_res = match sample_format {
                    cpal::SampleFormat::F32 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[f32], _| {
                                let mono = downmix_mono_f32(data, channels);
                                let _ = tx.try_send(mono);
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::I16 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[i16], _| {
                                let f32s: Vec<f32> =
                                    data.iter().map(|&s| (s as f32) / 32768.0).collect();
                                let mono = downmix_mono_f32(&f32s, channels);
                                let _ = tx.try_send(mono);
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::U16 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[u16], _| {
                                let f32s: Vec<f32> = data
                                    .iter()
                                    .map(|&s| ((s as f32) - 32768.0) / 32768.0)
                                    .collect();
                                let mono = downmix_mono_f32(&f32s, channels);
                                let _ = tx.try_send(mono);
                            },
                            err_fn,
                            None,
                        )
                    }
                    other => {
                        let _ = ready_tx
                            .send(Err(format!("不支持的麦克风采样格式: {other:?}")));
                        return;
                    }
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("创建麦克风录音流失败: {e}")));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(format!("启动麦克风录音失败: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                cb(VoicePipelineEvent::StateChanged {
                    state: "listening".to_string(),
                    detail: if hands_free {
                        if vad_kind == "silero_vad" {
                            "常驻 Silero VAD 收音中…".to_string()
                        } else {
                            "常驻能量 VAD 收音中（回退）…".to_string()
                        }
                    } else if force_manual_ptt {
                        "按住说话中，松开热键即停止并识别…".to_string()
                    } else {
                        "正在录音，再次点击停止并识别…".to_string()
                    },
                });

                while !stop_bg.load(Ordering::Acquire) {
                    match pcm_rx.recv_timeout(std::time::Duration::from_millis(60)) {
                        Ok(chunk) => {
                            let events = processor
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .feed_mono_samples(&chunk, sample_rate);
                            for ev in events {
                                cb(ev);
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                drop(stream);

                let final_events = processor
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .finish_utterance();
                for ev in final_events {
                    cb(ev);
                }
                cb(VoicePipelineEvent::StateChanged {
                    state: "idle".to_string(),
                    detail: "语音收音已停止".to_string(),
                });
            })
            .map_err(|e| format!("无法启动语音采集线程: {e}"))?;

        ready_rx
            .recv()
            .map_err(|_| "语音采集线程异常退出".to_string())??;
        Ok(Self {
            stop_flag,
            join: Some(join),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(jh) = self.join.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for LiveVoiceSession {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn downmix_mono_f32(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / (channels as f32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vad::EnergyVadBackend;

    struct MockAsr;
    impl AsrBackend for MockAsr {
        fn transcribe(&self, samples: &[f32], _sample_rate: u32) -> Result<String, String> {
            assert!(samples.len() >= MIN_ASR_SAMPLES_16K);
            Ok("你好梅尔测试语音闭环".to_string())
        }
    }

    #[test]
    fn voice_pipeline_gates_echo_and_transcribes_ungated_speech() {
        let gate = EchoGate::new(300);
        let vad = VadSegmenter::new(
            Box::new(EnergyVadBackend::new(0.08, 0.1, 0.15, 10.0)),
            Some(gate.clone()),
        );
        let mut proc = VoicePipelineProcessor::new(
            true,
            true,
            Some(gate.clone()),
            vad,
            Arc::new(MockAsr),
        );

        let mut speech: Vec<f32> = (0..8000)
            .map(|i| ((i as f32) * 0.17).sin() * 0.4)
            .collect();
        speech.extend(vec![0.0f32; 4800]);

        // While TTS playback is active, EchoGate drops frames -> zero transcripts
        gate.begin_playback();
        assert!(proc.feed_mono_samples(&speech, 16_000).is_empty());

        // When EchoGate opens -> VAD segments speech and MockAsr produces TranscriptReady
        gate.stop_immediately();
        let events = proc.feed_mono_samples(&speech, 16_000);
        assert!(events.iter().any(|e| matches!(
            e,
            VoicePipelineEvent::TranscriptReady {
                text,
                auto_send: true
            } if text == "你好梅尔测试语音闭环"
        )));
    }

    #[test]
    fn manual_ptt_buffers_while_held_and_transcribes_on_release() {
        let gate = EchoGate::new(150);
        let vad = VadSegmenter::new(
            Box::new(EnergyVadBackend::new(0.08, 0.1, 0.15, 10.0)),
            Some(gate.clone()),
        );
        // hands_free = false -> manual PTT/toggle buffering mode
        let mut proc = VoicePipelineProcessor::new(
            false,
            false,
            Some(gate.clone()),
            vad,
            Arc::new(MockAsr),
        );

        let speech: Vec<f32> = (0..8000)
            .map(|i| ((i as f32) * 0.15).sin() * 0.35)
            .collect();

        // EchoGate active drops frames even in manual PTT mode
        gate.begin_playback();
        assert!(proc.feed_mono_samples(&speech, 16_000).is_empty());

        // EchoGate inactive buffers without firing until finish_utterance (key release)
        gate.stop_immediately();
        assert!(proc.feed_mono_samples(&speech, 16_000).is_empty());

        let final_events = proc.finish_utterance();
        assert!(final_events.iter().any(|e| matches!(
            e,
            VoicePipelineEvent::TranscriptReady {
                text,
                auto_send: false
            } if text == "你好梅尔测试语音闭环"
        )));
    }
}

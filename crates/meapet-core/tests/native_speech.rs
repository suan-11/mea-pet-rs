//! Exercise the packaged speech models without using the microphone or a network service.
use meapet_audio::EchoGate;
use meapet_config::{VoiceAsrConfig, VoiceVadConfig, WakeWordConfig};
use meapet_tts::sherpa::{SherpaModelConfig, SherpaTtsEngine};
use meapet_voice::{
    build_vad_backend, resample_linear, KwsEchoFilter, SherpaKwsDetector, SherpaOnnxAsrBackend,
    VadSegmenter, VoicePipelineEvent, VoicePipelineProcessor,
};
use std::{path::PathBuf, sync::Arc};

#[tokio::test]
async fn mea_vits_switches_languages_without_translation() {
    use meapet_protocol::ReplySegment;
    use meapet_tts::{TranslationRouterConfig, TtsEngineKind, TtsRouter, TtsRouterConfig};

    let Some(bin) = std::env::var_os("MEAPET_TEST_NATIVE_BIN") else {
        return;
    };
    let bin = PathBuf::from(bin).canonicalize().unwrap();
    let router = TtsRouter::new(TtsRouterConfig {
        enabled: true,
        engine: TtsEngineKind::VitsOnnx,
        vits_model_dir: Some(bin.join("models/mea-vits")),
        sherpa_library_path: Some(bin.join("sherpa-onnx/sherpa-onnx-c-api.dll")),
        translation: TranslationRouterConfig {
            prefer_model_target_lang: false,
            translate_when_unsupported: false,
            ..Default::default()
        },
        ..Default::default()
    });
    assert_eq!(
        router.supports_language("ja-JP"),
        cfg!(feature = "vits-japanese")
    );
    assert!(router.supports_language("en-US"));
    let samples = [
        ("zh", "你好，欢迎回来。"),
        #[cfg(feature = "vits-japanese")]
        ("ja-JP", "こんにちは、今日もお疲れさま。"),
        ("en", "Welcome back. How was your day?"),
        #[cfg(feature = "vits-japanese")]
        ("jp", "明日は一緒に散歩しましょう。"),
        ("en-US", "Good morning. Thank you for your help."),
        ("zh-CN", "今天过得怎么样？"),
    ];
    for (lang, text) in samples {
        let audio = router
            .synthesize_segment(&ReplySegment::new(text, text, lang, "neutral", "", 0))
            .await
            .unwrap()
            .expect("supported language was skipped");
        assert_eq!(audio.engine, TtsEngineKind::VitsOnnx);
        assert_eq!(audio.sample_rate, 22050);
        assert!((500..15_000).contains(&audio.duration_ms));
        assert_eq!(&audio.wav_bytes[..4], b"RIFF");
        let voiced = audio.wav_bytes[44..]
            .chunks_exact(2)
            .filter(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 100)
            .count();
        assert!(voiced > 1000, "nearly silent output for {lang}");
        eprintln!(
            "Mea VITS {lang} {} ms, {voiced} active samples",
            audio.duration_ms
        );
        if let Some(dir) = std::env::var_os("MEAPET_TEST_VITS_OUTPUT") {
            std::fs::write(
                PathBuf::from(dir).join(format!("{lang}.wav")),
                audio.wav_bytes,
            )
            .unwrap();
        }
    }
    assert!(router
        .synthesize_segment(&ReplySegment::new("안녕", "안녕", "ko", "neutral", "", 0))
        .await
        .unwrap()
        .is_none());
}

#[test]
fn offline_speech_round_trip_with_packaged_models() {
    let Some(bin) = std::env::var_os("MEAPET_TEST_NATIVE_BIN") else {
        return;
    };
    let fixtures = PathBuf::from(
        std::env::var_os("MEAPET_TEST_SPEECH").expect("run scripts/test-speech.ps1 first"),
    );
    let bin = PathBuf::from(bin).canonicalize().unwrap();
    let models = bin.join("models");
    let lib = bin.join("sherpa-onnx/sherpa-onnx-c-api.dll");
    let tts = SherpaTtsEngine::load(
        std::slice::from_ref(&lib),
        &SherpaModelConfig::from_vits_dir(models.join("mea-vits")).unwrap(),
    )
    .unwrap();
    let speak = |text| {
        let audio = tts.synthesize(text, 0, 1.0).unwrap();
        assert_eq!(audio.channels, 1);
        assert!(audio.samples.iter().all(|x| x.is_finite()));
        let mut pcm = vec![0.0; 8000];
        pcm.extend(resample_linear(&audio.samples, audio.sample_rate, 16000));
        pcm.extend([0.0; 24000]);
        pcm
    };
    let fixture = |idx| {
        let path = fixtures.join(format!("wake-{idx}.raw"));
        let mut pcm = vec![0.0; 8000];
        let raw = std::fs::read(path).unwrap();
        pcm.extend(
            raw.chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]) as f32 / 32768.0),
        );
        pcm.extend([0.0; 16000]);
        pcm
    };
    let greeting = fixture(4);
    let wake = fixture(0);
    let gate = EchoGate::new(0);
    let asr = Arc::new(
        SherpaOnnxAsrBackend::load(
            Some(&lib),
            &VoiceAsrConfig {
                model_dir: models.join("voice_asr").display().to_string(),
                precision: "int8".into(),
                ..Default::default()
            },
            "zh",
        )
        .unwrap(),
    );
    use meapet_voice::AsrBackend;
    eprintln!("full={:?}", asr.transcribe(&greeting, 16000));
    let mut results = Vec::new();
    for hands_free in [true, false] {
        let (vad, kind) = build_vad_backend(
            Some(&lib),
            &VoiceVadConfig {
                model_path: models
                    .join("voice_vad/silero_vad.onnx")
                    .display()
                    .to_string(),
                ..Default::default()
            },
        );
        assert_eq!(kind, "silero_vad");
        let mut pipeline = VoicePipelineProcessor::new(
            hands_free,
            hands_free,
            Some(gate.clone()),
            VadSegmenter::new(vad, Some(gate.clone())),
            asr.clone(),
        );
        gate.begin_playback();
        for chunk in greeting.chunks(320) {
            assert!(pipeline.feed_mono_samples(chunk, 16000).is_empty());
        }
        gate.stop_immediately();
        let mut events = Vec::new();
        for chunk in greeting.chunks(320) {
            events.extend(pipeline.feed_mono_samples(chunk, 16000));
        }
        if hands_free {
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, VoicePipelineEvent::TranscriptReady { .. })),
                "Silero should detect the end before the manual flush: {events:?}"
            );
        } else {
            assert!(events.is_empty());
        }
        events.extend(pipeline.finish_utterance());
        eprintln!("hands_free={hands_free} {events:?}");
        let transcripts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                VoicePipelineEvent::TranscriptReady { text, auto_send } => {
                    assert_eq!(*auto_send, hands_free);
                    Some(text.as_str())
                }
                VoicePipelineEvent::Error { safe_message } => panic!("{safe_message}"),
                _ => None,
            })
            .collect();
        assert_eq!(transcripts.len(), 1);
        results.push(transcripts[0].to_string());
    }

    let mut detector = SherpaKwsDetector::load(
        Some(&lib),
        &WakeWordConfig {
            enabled: true,
            model_dir: models.join("voice_kws").display().to_string(),
            keywords_file: models.join("voice_kws/keywords.txt").display().to_string(),
        },
    )
    .unwrap();
    let mut filter = KwsEchoFilter::new(gate.clone());
    let mut detect = |pcm: &[f32]| {
        let mut hits = vec![];
        let mut gated = false;
        for frame in pcm.chunks(320) {
            if let Some(samples) = filter.filter(frame) {
                hits.extend(detector.feed_samples(samples));
                gated = false;
            } else if !gated {
                detector.reset();
                gated = true;
            }
        }
        hits
    };
    assert!(detect(&greeting).is_empty());
    gate.begin_playback();
    assert!(detect(&wake).is_empty());
    gate.stop_immediately();
    let hits = detect(&wake);
    eprintln!("wake hits={hits:?}");
    assert_eq!(hits, ["梅尔"]);
    for (idx, count) in [(1, 1), (2, 1), (3, 2), (4, 0), (5, 0), (6, 1)] {
        let pcm = fixture(idx);
        let hits = detect(&pcm);
        eprintln!("fixture {idx} hits={hits:?}");
        assert_eq!(hits, vec!["梅尔"; count], "fixture {idx}");
    }
    let short = speak("你好，欢迎回来。");
    let native_text = asr.transcribe(&short, 16000).unwrap();
    eprintln!("native VITS={native_text}");
    assert!(!native_text.is_empty());
    for text in results {
        assert_eq!(text, "你好欢迎回来");
    }
}

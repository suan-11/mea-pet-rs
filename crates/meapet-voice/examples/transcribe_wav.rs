//! Batch-check local speech samples without using a microphone or network.
//! Pass the runtime library, ASR model directory, language and WAV paths.
use meapet_config::VoiceAsrConfig;
use meapet_voice::{AsrBackend, SherpaOnnxAsrBackend};
use std::{env, error::Error, path::Path};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    let library = args.next().ok_or("missing Sherpa library")?;
    let model_dir = args.next().ok_or("missing model directory")?;
    let language = args.next().ok_or("missing language")?;
    let mut inputs = args.peekable();
    inputs.peek().ok_or("missing WAV file")?;
    let cfg = VoiceAsrConfig {
        provider: "sherpa_onnx".into(),
        model_dir,
        precision: "int8".into(),
        num_threads: 2,
        ..Default::default()
    };
    let asr = SherpaOnnxAsrBackend::load(Some(Path::new(&library)), &cfg, &language)?;
    for path in inputs {
        let mut reader = hound::WavReader::open(&path)?;
        let spec = reader.spec();
        if spec.channels != 1 || !(8_000..=96_000).contains(&spec.sample_rate) {
            return Err(format!("expected mono audio at 8–96 kHz in {path}").into());
        }
        let mut samples = match spec.sample_format {
            hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
            hound::SampleFormat::Int => reader
                .samples::<i16>()
                .map(|v| v.map(|x| f32::from(x) / 32768.0))
                .collect::<Result<Vec<_>, _>>()?,
        };
        let duration = samples.len() as u64 * 1000 / u64::from(spec.sample_rate);
        // Keep the unmodified readback. In particular, extra trailing silence
        // can produce spurious repetitions with the streaming Zipformer.
        let raw_text = asr.transcribe(&samples, spec.sample_rate)?;
        let mut result = serde_json::json!({
            "path": path, "duration_ms": duration, "model": asr.arch_label(),
            "text": raw_text, "tail_ms": 0,
        });
        if asr.arch_label().starts_with("sensevoice(") {
            // Match the Mandarin worker's end-of-speech context. Report both
            // readings so a second pass never hides an ambiguous ending.
            samples.resize(samples.len() + spec.sample_rate as usize * 3 / 5, 0.0);
            result["raw_text"] = raw_text.into();
            result["tail_ms"] = 600.into();
            result["text"] = asr.transcribe(&samples, spec.sample_rate)?.into();
        }
        println!("{result}");
    }
    Ok(())
}

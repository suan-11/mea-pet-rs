//! Pitch-preserving speech rate for the native worker's mono f32 WAV.
//! The v2Pro ONNX graph has no speed input. Align overlapping speech frames
//! (WSOLA) on the output timeline so the sample rate and voice pitch stay put.
use hound::{SampleFormat, WavReader, WavWriter};
use std::io::Cursor;

pub(super) fn apply(wav: Vec<u8>, speed: f32) -> Result<Vec<u8>, String> {
    if speed == 1.0 {
        return Ok(wav);
    }
    let mut reader = WavReader::new(Cursor::new(&wav)).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1 || spec.sample_format != SampleFormat::Float || spec.bits_per_sample != 32
    {
        return Err("GPT-SoVITS 变速需要单声道浮点 WAV".into());
    }
    let samples = reader
        .samples::<f32>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let output = stretch(&samples, spec.sample_rate as usize, speed);
    let mut buffer = Cursor::new(Vec::new());
    let mut writer = WavWriter::new(&mut buffer, spec).map_err(|e| e.to_string())?;
    for sample in output {
        writer.write_sample(sample).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(buffer.into_inner())
}

fn stretch(input: &[f32], rate: usize, speed: f32) -> Vec<f32> {
    let target = (input.len() as f64 / f64::from(speed)).round() as usize;
    // Use 40 ms frames with 50% overlap, shortened for very small clips.
    let hop = (rate / 50).min(input.len() / 4).min(target / 4);
    if hop == 0 {
        return input.to_vec();
    }
    let frame = 2 * hop;
    let last = input.len() - frame;
    let mut out = Vec::with_capacity(target);
    out.extend_from_slice(&input[..frame]);
    while out.len() < target {
        let advance = hop.min(target - out.len());
        let overlap = frame - advance;
        let pos = out.len() - overlap;
        // Anchor both ends and distribute time changes across the full utterance.
        let center = (pos as u64 * last as u64 / (target - frame) as u64) as usize;
        let offset = if pos + frame == target {
            last
        } else {
            best_overlap(input, &out[pos..], center, last, rate)
        };
        let next = &input[offset..offset + frame];
        for (i, (old, new)) in out[pos..].iter_mut().zip(next).enumerate() {
            let mix = (i + 1) as f32 / (overlap + 1) as f32;
            *old += (new - *old) * mix;
        }
        out.extend_from_slice(&next[overlap..]);
    }
    out
}

fn best_overlap(input: &[f32], tail: &[f32], center: usize, last: usize, rate: usize) -> usize {
    let radius = rate / 125; // +/- 8 ms
    let low = center.saturating_sub(radius);
    let high = (center + radius).min(last);
    let step = (rate / 8_000).max(1);
    let score = |start: usize| {
        let mut dot = 0.0;
        let mut energy = f32::EPSILON;
        for i in (0..tail.len()).step_by(step) {
            let (a, b) = (tail[i], input[start + i]);
            dot += a * b;
            energy += a * a + b * b;
        }
        dot / energy
    };
    // Sparse search followed by sample-accurate alignment. Equal scores
    // (notably silence) leave the nominal position unchanged.
    let mut best = center;
    let mut max = score(center);
    for start in (low..=high).step_by(step) {
        let value = score(start);
        if value > max {
            best = start;
            max = value;
        }
    }
    for start in best.saturating_sub(step).max(low)..=(best + step).min(high) {
        let value = score(start);
        if value > max {
            best = start;
            max = value;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_changes_duration_without_transposing_the_voice() {
        let rate = 32_000;
        let tone: Vec<_> = (0..rate)
            .map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin())
            .collect();
        for speed in [0.5, 0.8, 1.25, 2.0] {
            let out = stretch(&tone, rate, speed);
            assert_eq!(out.len(), (rate as f32 / speed).round() as usize);
            assert_eq!(out.first(), tone.first());
            assert_eq!(out.last(), tone.last());
            let cycles = out.windows(2).filter(|s| s[0] <= 0.0 && s[1] > 0.0).count();
            let hz = cycles as f32 * rate as f32 / out.len() as f32;
            assert!((hz - 220.0).abs() <= 3.0, "{speed}x changed pitch to {hz}");
        }
    }

    #[test]
    fn speech_wav_keeps_its_format_and_normal_speed_is_bit_exact() {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 32_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut buf = Cursor::new(Vec::new());
        let mut w = WavWriter::new(&mut buf, spec).unwrap();
        for _ in 0..3200 {
            w.write_sample(0.0f32).unwrap();
        }
        w.finalize().unwrap();
        let wav = buf.into_inner();
        assert_eq!(apply(wav.clone(), 1.0).unwrap(), wav);
        let out = apply(wav, 1.25).unwrap();
        let mut reader = WavReader::new(Cursor::new(out)).unwrap();
        assert_eq!(reader.spec(), spec);
        assert_eq!(reader.duration(), 2560);
        assert!(reader.samples::<f32>().all(|v| v.unwrap() == 0.0));
        assert!(apply(vec![0; 10], 1.2).is_err());
    }
}

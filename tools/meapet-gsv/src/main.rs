//! One offline job per desktop request. QA can submit multiple jobs for the
//! same voice in a batch to amortize ONNX startup. No live microphone or HTTP.
mod mandarin;
#[path = "../../../crates/meapet-tts/src/gsv/request.rs"]
mod request;

use gpt_sovits_onnx_rs::{
    configure_onnx_sessions, InferParams, LangId, OnnxSessionOptions, PostprocessParams,
    SamplingParams, TTSModel,
};
use hound::WavWriter;
use mandarin::{checked_chunks, Score, Target};
use meapet_config::VoiceAsrConfig;
use meapet_voice::{AsrBackend, SherpaOnnxAsrBackend};
use request::{MandarinCheck, Reference, Request};
use std::{
    error::Error,
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn language(code: &str) -> Result<LangId> {
    match code {
        "ja" => Ok(LangId::Japanese),
        "zh" | "en" => Ok(LangId::Auto),
        _ => Err("unsupported language".into()),
    }
}

struct Check {
    asr: SherpaOnnxAsrBackend,
    fallback: Option<Backup>,
}

/// Separate, lazy Mandarin text-to-semantic decoder. It has no voice decoder
/// of its own. Reference encoder, voice, frontends and speaker embedding all
/// come from the same Mea bundle. Never construct this for custom voices.
struct Backup {
    root: PathBuf,
    decoders: PathBuf,
    clip: Reference,
    needs_reference: bool,
    model: Option<TTSModel>,
}

impl Backup {
    fn switch_pair(&mut self, main: &mut TTSModel, change: request::ReferenceChange) -> Result<()> {
        let primary = change.primary;
        let prepare = |model: &mut TTSModel| -> Result<()> {
            model.process_reference_sync(
                &primary.audio,
                &primary.prompt,
                language(&primary.language)?,
            )?;
            Ok(())
        };
        if let Some(encoder) = &mut self.model {
            // Both paths use the same package, reference encoder, speaker
            // extractor and vocoder. Only the semantic decoders differ.
            // Transfer the reference in RAM at its original precision and
            // mark this decoder dirty before it can synthesize anything.
            self.needs_reference = true;
            prepare(encoder)?;
            main.restore_reference(&encoder.encode_reference()?)?;
        } else {
            prepare(main)?;
        }
        self.clip = change.alternate;
        Ok(())
    }

    fn get(&mut self) -> Result<&mut TTSModel> {
        if self.model.is_none() {
            let root = &self.root;
            self.model = Some(TTSModel::new(
                root.join("vits.onnx"),
                root.join("ssl.onnx"),
                root.join("t2s_encoder.onnx"),
                self.decoders.join("t2s_fs_decoder.onnx"),
                self.decoders.join("t2s_s_decoder.onnx"),
                Some(root.join("bert.onnx")),
                Some(root.join("g2pW.onnx")),
                Some(root.join("g2p_en")),
                Some(root.join("sv.onnx")),
            )?);
        }
        let model = self.model.as_mut().ok_or("missing decoder")?;
        if self.needs_reference {
            model.process_reference_sync(
                &self.clip.audio,
                &self.clip.prompt,
                language(&self.clip.language)?,
            )?;
            self.needs_reference = false;
        }
        Ok(model)
    }
}

impl Check {
    fn load(check: MandarinCheck, root: &Path) -> Result<Self> {
        let cfg = VoiceAsrConfig {
            provider: "sherpa_onnx".into(),
            model_dir: check.recognizer.to_str().ok_or("invalid ASR path")?.into(),
            precision: "int8".into(),
            num_threads: 2,
            ..Default::default()
        };
        let asr = SherpaOnnxAsrBackend::load(Some(&check.library), &cfg, "zh")?;
        Ok(Self {
            asr,
            fallback: check.alternate.map(|clip| Backup {
                root: root.into(),
                decoders: check.recognizer,
                clip,
                needs_reference: true,
                model: None,
            }),
        })
    }

    fn isolate(
        &self,
        isolated: &mandarin::Isolated,
        target: &Target,
        pcm: &mut Vec<f32>,
        rate: u32,
    ) -> Result<bool> {
        let Some(clip) = isolated.boundary(pcm, rate) else {
            return Ok(false);
        };
        let boundary = clip.end;
        let mut input = pcm.clone();
        input.resize(input.len() + rate as usize * 3 / 5, 0.0);
        let tail = self.asr.transcribe(&input[boundary..], rate)?;
        let whole = self.asr.transcribe(&input, rate)?;
        input.truncate(boundary);
        input.resize(boundary + rate as usize * 3 / 5, 0.0);
        let head = self.asr.transcribe(&input, rate)?;
        if !isolated.matches(target, &head, &tail, &whole)
            && !isolated.confirms_chuckles(&clip, &head, &tail, &whole)
        {
            return Ok(false);
        }
        pcm.truncate(boundary);
        Ok(true)
    }

    fn review_hesitation(
        &self,
        source: &str,
        target: &Target,
        samples: &mut Vec<f32>,
        rate: u32,
    ) -> Result<Score> {
        let mut best = None;
        for pcm in mandarin::hesitation_variants(samples, rate) {
            let score = self.score(source, target, &pcm, rate)?;
            if score.reject {
                continue;
            }
            let raw = self.asr.transcribe(&pcm, rate)?;
            let clear = !target.compare(&raw).reject;
            if clear || best.is_none() {
                best = Some((pcm, score));
            }
            if clear {
                break;
            }
        }
        if let Some((pcm, score)) = best {
            *samples = pcm;
            return Ok(score);
        }
        Ok(Score {
            reject: true,
            errors: usize::MAX,
        })
    }

    fn review_join(&self, left: &Clip, right: &Clip) -> Result<Option<usize>> {
        if left.format != right.format {
            return Err("inconsistent audio formats".into());
        }
        let rate = left.format.sample_rate;
        let length = left.samples.len() + right.samples.len();
        // Keep the recognizer's input bounded even on very slow speech.
        // Longer passages have still passed their individual checks.
        if length > rate as usize * 24 {
            return Ok(None);
        }
        let Some(join) = mandarin::Join::new(&left.text, &right.text) else {
            return Ok(None);
        };
        let padded = length + rate as usize * 3 / 5;
        let mut audio = Vec::with_capacity(padded);
        audio.extend_from_slice(&left.samples);
        audio.extend_from_slice(&right.samples);
        audio.resize(padded, 0.0);
        Ok(join.retry(&self.asr.transcribe(&audio, rate)?))
    }

    fn score(&self, source: &str, target: &Target, samples: &[f32], rate: u32) -> Result<Score> {
        // Give the recognizer some end-of-speech context. Do not change the
        // samples we actually play, including quiet consonants at both ends.
        let mut input = samples.to_vec();
        input.resize(input.len() + (rate as usize * 3 / 5), 0.0);
        let transcript = self.asr.transcribe(&input, rate)?;
        let score = target.rank(source, &transcript);
        if !score.reject && target.short_phrase() {
            let raw = self.asr.transcribe(samples, rate)?;
            return Ok(target.recheck_short(score, &raw));
        }
        if target.has_foreign_word() && (score.reject || score.errors > 0) {
            // Padding can turn a correctly recognized "C P U" into "CU".
            // Check the unchanged samples before requesting another take.
            let raw = self.asr.transcribe(samples, rate)?;
            return Ok(target.recheck_mixed(&transcript, score, &raw));
        }
        if score.reject {
            if let Some((tail, phrase)) = target.laugh_tail(&transcript, &input, rate) {
                let second = self.asr.transcribe(tail, rate)?;
                let exact = phrase.compare(&second);
                if !exact.reject && exact.errors == 0 {
                    return Ok(exact);
                }
            }
        }
        Ok(score)
    }
}

fn run(request: Request, session: bool) -> Result<ExitCode> {
    use std::io::{BufRead, Write};
    let startup = Instant::now();
    configure_onnx_sessions(OnnxSessionOptions { spinning: false })?;
    let can_switch = session
        && request.language == "zh"
        && request
            .check
            .as_ref()
            .is_some_and(|c| c.alternate.is_some());
    // Release the primary reference encoders after the initial prompt.
    // If the fallback is loaded it already holds the same encoders.
    let mut model = TTSModel::from_bundle_lazy_reference(&request.model)?;
    model.process_reference_sync(
        &request.reference,
        &request.prompt,
        language(&request.reference_language)?,
    )?;
    let mut params = InferParams::from_bundle(&request.model)?;
    params.top_k = request.top_k as usize;
    params.top_p = request.top_p;
    params.temperature = request.temperature;
    params.seed = Some(request.seed);
    let sampling = params.to_sampling_params();
    let lang = language(&request.language)?;
    let mut check = if request.language == "zh" {
        request
            .check
            .map(|c| Check::load(c, &request.model))
            .transpose()?
    } else {
        None
    };
    let startup_ms = startup.elapsed().as_millis();
    let mut failed = false;
    // Model, language, sampling and ASR stay fixed until EOF. Only known
    // pairs of packaged primary/alternate references may change in-session.
    let stdin = io::stdin();
    let subsequent = stdin
        .lock()
        .lines()
        .take(if session { usize::MAX } else { 0 })
        .map(|line| -> Result<request::Job> { Ok(serde_json::from_str(&line?)?) });
    for (index, job) in request
        .jobs
        .into_iter()
        .map(Ok)
        .chain(subsequent)
        .enumerate()
    {
        let job = job?;
        let now = Instant::now();
        let switched = job.references.is_some();
        if let Some(change) = job.references {
            if !can_switch || index == 0 {
                return Err("unexpected reference change".into());
            }
            let secondary = check
                .as_mut()
                .and_then(|c| c.fallback.as_mut())
                .ok_or("missing alternate decoder")?;
            secondary.switch_pair(&mut model, change)?;
        }
        let mut stats = Stats::default();
        let mut chunks = if check.is_some() {
            checked_chunks(&job.text, |part| {
                render(
                    &mut model,
                    sampling,
                    lang,
                    part,
                    check.as_mut(),
                    &mut stats,
                    None,
                )
            })?
        } else {
            render(
                &mut model, sampling, lang, &job.text, None, &mut stats, None,
            )?
            .map(|one| vec![one])
        };
        if let (Some(parts), Some(guard)) = (&mut chunks, &mut check) {
            // A fragment may sound different in context. Only replace the
            // suspect part. Never write or play a partly verified prefix.
            for i in 1..parts.len() {
                let Some(side) = guard.review_join(&parts[i - 1], &parts[i])? else {
                    continue;
                };
                let bad = i - 1 + side;
                stats.join_retries += 1;
                let repair = Repair {
                    tried: parts[bad].tried,
                    before: bad.checked_sub(1).map(|j| &parts[j]),
                    after: (bad < i).then(|| &parts[i]),
                };
                let Some(replacement) = render(
                    &mut model,
                    sampling,
                    lang,
                    &parts[bad].text,
                    Some(guard),
                    &mut stats,
                    Some(repair),
                )?
                else {
                    chunks = None;
                    break;
                };
                parts[bad] = replacement;
            }
        }
        let parts = chunks.as_ref().map_or(0, Vec::len);
        let complete = chunks.is_some();
        if let Some(chunks) = chunks {
            let spec = chunks[0].format;
            let mut writer = WavWriter::create(&job.output, spec)?;
            for clip in chunks {
                if spec != clip.format {
                    return Err("inconsistent audio formats".into());
                }
                stats.fallback_parts +=
                    usize::from(matches!(clip.take, mandarin::Take::Alternate(_)));
                for sample in clip.samples {
                    writer.write_sample(sample)?;
                }
            }
            writer.finalize()?;
        } else {
            failed = true;
        }
        println!(
            "{}",
            serde_json::json!({"index":index,"complete":complete,"parts":parts,
            "can_switch":can_switch,"switched":switched,
            "startup_ms":if index == 0 { startup_ms } else { 0 },
            "attempts":stats.attempts,"join_retries":stats.join_retries,"fallback_parts":stats.fallback_parts,"elapsed_ms":now.elapsed().as_millis()})
        );
        io::stdout().flush()?;
    }
    Ok(if failed {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    })
}

#[derive(Default)]
struct Stats {
    attempts: usize,
    fallback_parts: usize,
    join_retries: usize,
}

struct Clip {
    text: String,
    format: hound::WavSpec,
    samples: Vec<f32>,
    take: mandarin::Take,
    tried: usize,
}

struct Repair<'a> {
    tried: usize,
    before: Option<&'a Clip>,
    after: Option<&'a Clip>,
}

impl Repair<'_> {
    fn accepted(&self, check: &Check, clip: &Clip) -> Result<bool> {
        if let Some(before) = self.before {
            if check.review_join(before, clip)?.is_some() {
                return Ok(false);
            }
        }
        if let Some(after) = self.after {
            if check.review_join(clip, after)?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn render(
    model: &mut TTSModel,
    sampling: SamplingParams,
    lang: LangId,
    text: &str,
    mut check: Option<&mut Check>,
    stats: &mut Stats,
    repair: Option<Repair<'_>>,
) -> Result<Option<Clip>> {
    let target = check.as_ref().and_then(|_| Target::new(text));
    let mut best = None;
    let mut fewest = usize::MAX;
    let alternate = check.as_ref().is_some_and(|c| c.fallback.is_some());
    let spaced = target
        .as_ref()
        .and_then(|_| mandarin::spaced_interjections(text));
    let mixed = target
        .as_ref()
        .filter(|t| t.has_foreign_word())
        .and_then(|_| mandarin::mixed_retry(text));
    let plan = mandarin::takes(text, target.as_ref(), alternate);
    // An accepted take may have been the best of several. Skip every
    // already evaluated seed on a join retry, including rejected ones.
    let skip = repair.as_ref().map_or(0, |r| r.tried);
    let mut tried = skip;
    for (index, (take, clip)) in plan.into_iter().enumerate().skip(skip) {
        if clip.is_some() && best.is_some() {
            break;
        }
        tried = index + 1;
        let (voice, offset) = match take {
            mandarin::Take::Original(seed) => (&mut *model, seed),
            mandarin::Take::Alternate(seed) => {
                let decoder = check
                    .as_mut()
                    .and_then(|c| c.fallback.as_mut())
                    .ok_or("missing alternate decoder")?;
                (decoder.get()?, seed)
            }
        };
        let mut params = sampling;
        params.seed = sampling.seed.map(|seed| seed.wrapping_add(offset));
        let phrase = clip.map(|c| c.phrase());
        let separated;
        let input = if let Some(ref phrase) = phrase {
            phrase.as_str()
        } else if index == 0 {
            text
        } else if let Some(ref spaced) = spaced {
            if matches!(take, mandarin::Take::Alternate(0 | 3)) {
                separated = spaced.replace('，', "。");
                separated.as_str()
            } else {
                spaced.as_str()
            }
        } else if matches!(offset, 1 | 4 | 6 | 7) {
            mixed.as_deref().unwrap_or(text)
        } else {
            text
        };
        stats.attempts += 1;
        let (format, mut samples) =
            voice.synthesize_sync(input, params, lang, PostprocessParams::default())?;
        if samples.is_empty() || samples.iter().any(|x| !x.is_finite()) {
            continue;
        }
        let candidate = |samples| Clip {
            text: text.to_owned(),
            format,
            samples,
            take,
            tried,
        };
        let (Some(check), Some(target)) = (check.as_ref(), target.as_ref()) else {
            return Ok(Some(candidate(samples)));
        };
        if let Some(clip) = clip {
            if check.isolate(&clip, target, &mut samples, format.sample_rate)? {
                return Ok(Some(candidate(samples)));
            }
            continue;
        }
        let score = if spaced.is_some() && index > 0 {
            check.review_hesitation(text, target, &mut samples, format.sample_rate)?
        } else {
            check.score(text, target, &samples, format.sample_rate)?
        };
        if !score.reject && score.errors < fewest {
            let candidate = candidate(samples);
            if let Some(repair) = &repair {
                if !repair.accepted(check, &candidate)? {
                    continue;
                }
                return Ok(Some(candidate));
            }
            fewest = score.errors;
            best = Some(candidate);
        }
        // One homophone or a final particle alone should not load another
        // decoder. Several adjacent homophones can mask a misread phrase.
        if target.settled(fewest, index) {
            break;
        }
    }
    if let Some(best) = &mut best {
        best.tried = tried;
    }
    Ok(best)
}

fn main() -> Result<ExitCode> {
    if std::env::args().nth(1).as_deref() == Some("--session") {
        let mut first = String::new();
        io::stdin().read_line(&mut first)?;
        run(serde_json::from_str(&first)?, true)
    } else {
        let request = serde_json::from_reader(io::stdin().lock())?;
        run(request, false)
    }
}

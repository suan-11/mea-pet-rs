//! Check the speech we actually rendered. Never shorten or deduplicate the input.
use gpt_sovits_onnx_rs::text_normalize::text_normalize_zh;
use pinyin::ToPinyin;

/// Keep the context of short clauses ("你好呀，…"). Independently validate
/// longer passages so an error at the end doesn't replay the whole paragraph.
/// Each slice is verbatim, including punctuation and whitespace.
pub fn passages(text: &str) -> Vec<&str> {
    const LIMIT: usize = 36;
    let mut rest = text;
    let mut parts = Vec::new();
    while rest.chars().nth(LIMIT).is_some() {
        let mut stop = None;
        let mut comma = None;
        let mut last = None;
        let mut count = 0;
        for (i, c) in rest.char_indices() {
            if c.is_alphanumeric() {
                if count == LIMIT {
                    // Do not split an ASCII word, date, decimal or time just
                    // because it crosses the syllable budget. An abnormally
                    // long token still has to make forward progress.
                    let token = |c: char| c.is_ascii_alphanumeric() || ".,:/-".contains(c);
                    let prefix = &rest[..i];
                    let start = prefix.trim_end_matches(token).len();
                    last = Some(if c.is_ascii_alphanumeric() && start > 0 {
                        start
                    } else {
                        i
                    });
                    break;
                }
                count += 1;
            }
            if count >= 8 {
                let end = i + c.len_utf8();
                if "。！？!?；;\n".contains(c) {
                    stop = Some(end);
                } else if "，、：".contains(c)
                    || c.is_whitespace()
                    || (c == ',' && !rest[end..].starts_with(|n: char| n.is_ascii_digit()))
                {
                    comma = Some(end);
                }
            }
        }
        let Some(limit) = last else { break };
        let end = stop.or(comma).unwrap_or(limit);
        parts.push(&rest[..end]);
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts
}

/// Prefer a boundary near the middle of a rejected take. A comma inside
/// a number and an unchecked (e.g. English-only) half are never eligible.
fn retry_split(text: &str) -> Option<(&str, &str)> {
    let total = text.chars().filter(|c| c.is_alphanumeric()).count();
    let mut before = 0usize;
    let mut choices = Vec::new();
    for (i, c) in text.char_indices() {
        before += usize::from(c.is_alphanumeric());
        let after = total - before;
        if before < 3 || after < 3 {
            continue;
        }
        let end = i + c.len_utf8();
        let stop = "。！？!?；;\n".contains(c);
        if stop
            || "，、：".contains(c)
            || (c == ',' && !text[end..].starts_with(|n: char| n.is_ascii_digit()))
        {
            choices.push((!stop, before.abs_diff(after), end));
        }
    }
    let (_, _, end) = choices.into_iter().min()?;
    let (left, right) = text.split_at(end);
    Target::new(left)?;
    Target::new(right)?;
    Some((left, right))
}

/// Retry each failed passage as two independently checked clauses at most
/// once. Drop every previously accepted chunk when either half fails.
pub fn checked_chunks<T, E>(
    text: &str,
    mut synthesize: impl FnMut(&str) -> Result<Option<T>, E>,
) -> Result<Option<Vec<T>>, E> {
    let mut chunks = Vec::new();
    for part in passages(text) {
        if let Some(chunk) = synthesize(part)? {
            chunks.push(chunk);
            continue;
        }
        let Some((left, right)) = retry_split(part) else {
            return Ok(None);
        };
        for clause in [left, right] {
            let Some(chunk) = synthesize(clause)? else {
                return Ok(None);
            };
            chunks.push(chunk);
        }
    }
    Ok((!chunks.is_empty()).then_some(chunks))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Sound {
    Han(&'static str),
    // Only the particle 啦 can reduce to 了 at a clause boundary.
    ParticleLa,
    Foreign(String),
}

fn sounds(text: &str) -> Vec<Sound> {
    let mut result = Vec::new();
    // Keep individual Latin words. "Hello hello" must not align with a
    // single "Hello", even when surrounded by perfectly spoken Mandarin.
    let mut start = 0;
    while let Some(offset) = text[start..].find(|c: char| c.is_ascii_alphabetic()) {
        let i = start + offset;
        add_han(&mut result, &text[start..i]);
        let len = text[i..]
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        start = i + len;
        result.push(Sound::Foreign(text[i..start].to_ascii_lowercase()));
    }
    add_han(&mut result, &text[start..]);
    result
}

fn add_han(result: &mut Vec<Sound>, text: &str) {
    if text.is_empty() {
        return;
    }
    let normalized = text_normalize_zh(text);
    let mut previous = ' ';
    let mut chars = normalized.chars().peekable();
    while let Some(c) = chars.next() {
        // Erhua is commonly transcribed as the base syllable alone.
        if c == '儿' && "会这那哪点玩".contains(previous) {
            previous = c;
            continue;
        }
        if c == '啦' && chars.peek().is_none_or(|next| !next.is_alphanumeric()) {
            result.push(Sound::ParticleLa);
        } else if let Some(py) = c.to_pinyin() {
            result.push(Sound::Han(py.plain()));
        }
        previous = c;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, PartialOrd, Ord)]
struct Edits {
    total: usize,
    gaps: usize,
    uncertain: usize,
}

impl Edits {
    fn gap(self) -> Self {
        Self {
            total: self.total + 1,
            gaps: self.gaps + 1,
            ..self
        }
    }
}

/// Chinese ASR sometimes leaves out a vowel inside an English consonant
/// cluster, or spells the short /ʌ/ as 'a' or 'o'. Require the same onset,
/// the entire coda, and every other letter. Rank these below an exact word.
fn reduced_vowel(word: &str, heard: &str) -> bool {
    if word.len() < 3 || heard.len() < 3 {
        return false;
    }
    let consonant = |b: u8| !b"aeiou".contains(&b);
    let Some(i) = word.bytes().position(|b| !consonant(b)) else {
        return false;
    };
    if i == 0 || !heard.starts_with(&word[..i]) {
        return false;
    }
    let tail = &word[i + 1..];
    if tail.is_empty() || !tail.bytes().all(consonant) {
        return false;
    }
    let Some(vowel) = heard[i..].strip_suffix(tail) else {
        return false;
    };
    (vowel.is_empty() && tail.len() >= 2)
        || (word.as_bytes()[i] == b'u' && matches!(vowel, "a" | "o" | "au"))
}

/// ASR can split the letters of an initialism ("G P U", "G PU"). Match
/// *all* the fragments of this word, never an arbitrary span of Mandarin.
fn spelled_start(word: &str, heard: &[Sound]) -> Option<usize> {
    let mut rest = word;
    for (i, sound) in heard.iter().enumerate().rev() {
        let Sound::Foreign(part) = sound else {
            return None;
        };
        rest = rest.strip_suffix(part.as_str())?;
        if rest.is_empty() {
            return Some(i);
        }
    }
    None
}

/// Align every syllable, including repeated syllables and foreign words.
fn align(target: &[Sound], actual: &[Sound]) -> Edits {
    let mut row: Vec<_> = (0..=actual.len())
        .map(|i| Edits {
            total: i,
            gaps: i,
            uncertain: 0,
        })
        .collect();
    let mut next = row.clone();
    for syllable in target {
        next[0] = row[0].gap();
        for (j, heard) in actual.iter().enumerate() {
            let mut change = row[j];
            match (syllable, heard) {
                (Sound::Foreign(word), Sound::Foreign(fragment)) if word != fragment => {
                    if let Some(start) = spelled_start(word, &actual[..=j]) {
                        change = row[start];
                    } else if reduced_vowel(word, fragment) {
                        change.uncertain += 1;
                    } else {
                        change.total += 1;
                    }
                }
                (Sound::ParticleLa, Sound::Han("le")) => change.uncertain += 1,
                (Sound::ParticleLa, Sound::Han("la")) | (Sound::Han("la"), Sound::ParticleLa) => (),
                _ if syllable != heard => change.total += 1,
                _ => (),
            }
            next[j + 1] = change.min(row[j + 1].gap()).min(next[j].gap());
        }
        std::mem::swap(&mut row, &mut next);
    }
    row[actual.len()]
}

fn new_loop(target: &[Sound], actual: &[Sound]) -> bool {
    // Compare both ways: a loop can replace the ending of a sentence, and
    // one copy of an intended repetition can be garbled without a gap.
    (1..=actual.len() / 2).any(|width| {
        let size = 2 * width;
        actual.windows(size).any(|window| {
            window[width..] == window[..size - width]
                && !target.windows(size).any(|expected| expected == window)
        })
    })
}

/// Keep the first rendering verbatim. On a mixed-language retry, inserting
/// a breath before the next Mandarin clause can restore its initial sound.
/// Spell out short uppercase initialisms on this retry
/// ("VS Code" would otherwise be expanded to "versus code").
pub fn mixed_retry(text: &str) -> Option<String> {
    let mut rest = text;
    let mut result = String::new();
    while let Some(i) = rest.find(|c: char| c.is_ascii_alphabetic()) {
        result.push_str(&rest[..i]);
        rest = &rest[i..];
        let n = rest.bytes().take_while(u8::is_ascii_alphabetic).count();
        let word = &rest[..n];
        rest = &rest[n..];
        let next = rest.trim_start().chars().next();
        let upper = word.bytes().all(|b| b.is_ascii_uppercase());
        if upper
            && ((2..=3).contains(&n) || (n == 4 && next.is_some_and(|c| c.is_ascii_alphabetic())))
        {
            for (idx, c) in word.chars().enumerate() {
                if idx > 0 {
                    result.push(' ');
                }
                result.push(c);
            }
        } else {
            result.push_str(word);
            if word[1..].bytes().all(|b| b.is_ascii_lowercase())
                && !upper
                && next.is_some_and(|c| c.to_pinyin().is_some())
            {
                result.push('，');
                rest = rest.trim_start();
            }
        }
    }
    result.push_str(rest);
    (result != text).then_some(result)
}

/// A short nasal response often collapses into a single sustained sound.
/// On a retry add a pause only between repeated interjections. Preserve
/// every character of the request and compare against the original.
pub fn spaced_interjections(text: &str) -> Option<String> {
    let mut words = text.chars().filter(|c| c.is_alphanumeric());
    let first = words.next()?;
    if !matches!(first, '嗯' | '哦') || words.any(|c| c != first) {
        return None;
    }
    let mut spaced = String::new();
    for c in text.chars() {
        if c == first && spaced.ends_with(c) {
            spaced.push('，');
        }
        spaced.push(c);
    }
    (spaced != text).then_some(spaced)
}

/// Shorten only long internal silences between repeated nasal syllables.
/// Keep the leading and trailing breaths. ASR checks the modified PCM.
fn shorten_hesitation(samples: &mut Vec<f32>, rate: u32, keep: usize) {
    let frame = (rate / 50).max(1) as usize;
    let energy = |chunk: &[f32]| chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32;
    let peak = samples.chunks(frame).map(energy).fold(0.0, f32::max);
    let mut silent = 0;
    let mut ranges = Vec::new();
    for (i, chunk) in samples.chunks(frame).enumerate() {
        if energy(chunk) <= peak * 0.015_f32.powi(2) {
            silent += 1;
            continue;
        }
        if silent >= 24 && silent > keep && silent < i {
            let side = keep / 2;
            ranges.push((i - silent + side) * frame..(i - side) * frame);
        }
        silent = 0;
    }
    for region in ranges.into_iter().rev() {
        samples.drain(region);
    }
}

/// Retry the same two (or more) sounds with different amounts of the
/// *existing* internal silence. No syllable is copied, cut or extended.
pub fn hesitation_variants(samples: &[f32], rate: u32) -> impl Iterator<Item = Vec<f32>> + '_ {
    let mut last_len = None;
    [18, 24, 12].into_iter().filter_map(move |keep| {
        let mut pcm = samples.to_vec();
        shorten_hesitation(&mut pcm, rate, keep);
        if last_len == Some(pcm.len()) {
            return None;
        }
        last_len = Some(pcm.len());
        Some(pcm)
    })
}

/// Seek a continuous 160 ms pause and split in its middle. The words after
/// the split must still pass an independent recognition check.
fn first_pause(samples: &[f32], rate: u32) -> Option<(Vec<f32>, usize, usize)> {
    let frame = (rate / 50).max(1) as usize;
    let envelope: Vec<f32> = samples
        .chunks(frame)
        .map(|chunk| (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32).sqrt())
        .collect();
    let peak = envelope.iter().copied().fold(0.0, f32::max);
    let start = envelope.iter().position(|v| *v > peak * 0.12)?;
    let last = envelope.iter().rposition(|v| *v > peak * 0.12)?;
    let gap = (start + 5..last.saturating_sub(10))
        .find(|&i| envelope[i..i + 8].iter().all(|v| *v < peak * 0.04))?;
    Some((envelope, gap, (gap + 4) * frame))
}

/// Count distinct bursts before a clear pause. An omitted laugh cannot
/// borrow syllables from the rest of the sentence.
fn laugh_boundary(samples: &[f32], rate: u32, count: usize) -> Option<(usize, Vec<usize>)> {
    let (envelope, gap, end) = first_pause(samples, rate)?;
    if gap > 20 + 17 * count {
        return None;
    }
    let lead = &envelope[..gap];
    let top = lead.iter().copied().fold(0.0, f32::max);
    let smooth: Vec<f32> = (0..gap)
        .map(|i| {
            let prev = if i > 0 { lead[i - 1] } else { 0.0 };
            (prev + 2.0 * lead[i] + lead.get(i + 1).copied().unwrap_or(0.0)) / 4.0
        })
        .collect();
    let mut peaks: Vec<usize> = Vec::new();
    for i in 1..gap - 1 {
        if smooth[i] < top * 0.30 || smooth[i] <= smooth[i - 1] || smooth[i] < smooth[i + 1] {
            continue;
        }
        if let Some(p) = peaks.last_mut() {
            let valley = smooth[*p..i].iter().copied().fold(top, f32::min);
            if i - *p < 4 || valley > 0.65 * smooth[*p].min(smooth[i]) {
                if smooth[i] > smooth[*p] {
                    *p = i;
                }
                continue;
            }
        }
        peaks.push(i);
    }
    (peaks.len() == count).then_some((end, peaks))
}

fn periodic(frame: &[f32], rate: usize, threshold: f32) -> bool {
    let energy = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
    (rate / 640..=rate / 135).step_by(2).any(|lag| {
        let a = &frame[..frame.len() - lag];
        let b = &frame[lag..];
        let dot = a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        dot > threshold * (energy(a) * energy(b)).sqrt()
    })
}

/// The recognizer can compress non-verbal laughter to one interjection.
/// Require a distinct, pitched nucleus at every peak, an aspirated onset
/// and a plausible cadence. Separated clicks, a sigh, and a single sustained
/// vowel do not qualify. Only standalone repetitions of 哈 use this test.
fn voiced_chuckles(head: &[f32], rate: u32, peaks: &[usize]) -> bool {
    if peaks.len() < 2
        || peaks.windows(2).any(|w| !(4..=17).contains(&(w[1] - w[0])))
        || !has_aspirated_onset(head, rate)
    {
        return false;
    }
    let rate = rate as usize;
    let step = rate / 50;
    let width = rate * 3 / 100;
    let mut weak = 0;
    for &peak in peaks {
        // The last chuckle may be softer than the others. At most one
        // nucleus may have weak periodicity, but it must still be voiced.
        let sustained = |threshold| {
            let mut previous = false;
            for i in peak.saturating_sub(2)..=peak + 2 {
                let start = i * step;
                let Some(frame) = head.get(start..start + width) else {
                    break;
                };
                let voiced = periodic(frame, rate, threshold);
                if previous && voiced {
                    return true;
                }
                previous = voiced;
            }
            false
        };
        if !sustained(0.68) {
            weak += 1;
            if weak > 1 || !sustained(0.50) {
                return false;
            }
        }
    }
    true
}

/// A single interjection 哈 may be heard as its vowel 啊. Require at least
/// 40 ms of aspiration immediately followed by a voiced nucleus. Pure air,
/// silence and an unaspirated vowel cannot stand in for a missing syllable.
/// Use 30 ms autocorrelation windows, advancing 20 ms at a time.
fn has_aspirated_onset(samples: &[f32], rate: u32) -> bool {
    if !(8_000..=96_000).contains(&rate) {
        return false;
    }
    let rate = rate as usize;
    let step = rate / 50;
    let windows = samples.windows(rate * 3 / 100).step_by(step);
    let energy = |frame: &[f32]| frame.iter().map(|x| x * x).sum::<f32>();
    let peak = windows.clone().map(energy).fold(0.0, f32::max);
    if peak <= 0.0 {
        return false;
    }
    let mut breath = 0;
    let mut voiced = 0;
    for frame in windows {
        let power = energy(frame);
        if power < peak * 0.06_f32.powi(2) {
            breath = 0;
            voiced = 0;
            continue;
        }
        if periodic(frame, rate, 0.68) {
            if breath < 2 {
                return false;
            }
            if power > peak * 0.25_f32.powi(2) {
                voiced += 1;
                if voiced >= 2 {
                    return true;
                }
            }
        } else {
            breath += 1;
            voiced = 0;
        }
    }
    false
}

/// When a brief response collapses into a sigh or a mixed-language
/// command loses a word, try a known continuation. It is never returned.
#[derive(Clone, Copy)]
pub struct Isolated<'a> {
    token: &'a str,
    context: &'static str,
    kind: Isolation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Isolation {
    Syllable,
    Laughter(usize),
    Mixed,
}

pub struct Opening {
    pub end: usize,
    chuckles: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Take {
    Original(u64),
    Alternate(u64),
}

impl<'a> Isolated<'a> {
    pub fn new(text: &'a str) -> Option<Self> {
        let token = text
            .trim()
            .trim_end_matches(['。', '！', '？', '!', '?', '.', '…', '~', '～']);
        let count = token.chars().count();
        let first = token.chars().next()?;
        let laughs = (2..=6).contains(&count)
            && matches!(first, '哈' | '嘿' | '呵')
            && token.chars().all(|c| c == first);
        let (kind, context) = if laughs {
            (Isolation::Laughter(count), "你好呀")
        } else if count == 1 && first.to_pinyin().is_some() {
            (Isolation::Syllable, "你好呀")
        } else if count <= 24
            && token.chars().any(|c| c.is_ascii_alphabetic())
            && token.chars().any(|c| c.to_pinyin().is_some())
            && token
                .chars()
                .all(|c| c.is_alphanumeric() || c.is_whitespace())
        {
            (Isolation::Mixed, "好吗")
        } else {
            return None;
        };
        Some(Self {
            token,
            context,
            kind,
        })
    }

    pub fn chuckle(&self) -> bool {
        matches!(self.kind, Isolation::Laughter(_)) && self.token.starts_with('哈')
    }

    pub fn phrase(&self) -> String {
        format!("{}，{}。", self.token, self.context)
    }

    /// A greeting can suppress a short chuckle. Retry it as a reaction to
    /// a different continuation, using the same verification for both.
    pub fn takes(self) -> Vec<(Take, Self)> {
        if self.kind == Isolation::Mixed {
            return vec![(Take::Alternate(1), self)];
        }
        let mut takes = Vec::new();
        if matches!(self.kind, Isolation::Laughter(_)) {
            takes.push((Take::Original(1), self));
            takes.push((
                Take::Alternate(1),
                Self {
                    context: "我知道了",
                    ..self
                },
            ));
        }
        takes.extend([0, 2, 3].map(|seed| (Take::Alternate(seed), self)));
        if matches!(self.kind, Isolation::Laughter(_)) {
            takes.push((
                Take::Alternate(0),
                Self {
                    context: "我开玩笑的",
                    ..self
                },
            ));
        }
        takes
    }

    pub fn boundary(&self, samples: &[f32], rate: u32) -> Option<Opening> {
        let count = match self.kind {
            Isolation::Mixed => {
                let (_, _, end) = first_pause(samples, rate)?;
                return Some(Opening {
                    end,
                    chuckles: false,
                });
            }
            Isolation::Syllable => 1,
            Isolation::Laughter(n) => n,
        };
        let (end, peaks) = laugh_boundary(samples, rate, count)?;
        let head = &samples[..end];
        if self.token == "哈" && !has_aspirated_onset(head, rate) {
            return None;
        }
        Some(Opening {
            end,
            chuckles: self.chuckle() && voiced_chuckles(head, rate, &peaks),
        })
    }

    pub fn confirms_chuckles(&self, clip: &Opening, head: &str, tail: &str, whole: &str) -> bool {
        if !clip.chuckles || !self.chuckle() {
            return false;
        }
        let context = sounds(self.context);
        if sounds(tail) != context {
            return false;
        }
        let nonverbal =
            |syllables: &[Sound]| matches!(syllables, [] | [Sound::Han("ha" | "a" | "hei" | "he")]);
        if !nonverbal(&sounds(head)) {
            return false;
        }
        let heard = sounds(whole);
        // A soft first syllable may merge with the chuckle. It must have
        // been present in the independent transcription of the entire tail.
        heard
            .strip_suffix(context.as_slice())
            .is_some_and(nonverbal)
            || (heard.len() >= 2 && heard == context[1..])
    }

    pub fn matches(&self, target: &Target, head: &str, tail: &str, whole: &str) -> bool {
        let context = sounds(self.context);
        if sounds(tail) != context {
            return false;
        }
        let readback = sounds(head);
        if self.kind == Isolation::Mixed {
            // A lexical phrase gets none of the allowances for nonverbal
            // sounds. Require the complete original phrase twice.
            return readback == target.expected
                && sounds(whole).strip_suffix(context.as_slice()) == Some(readback.as_slice());
        }
        if readback == target.expected {
            return true;
        }
        // A solitary chuckle is often absent from ASR. Accept only the
        // expected laughter plus the known continuation, or that continuation
        // alone when the acoustics verified the exact number of bursts.
        let heard = sounds(whole);
        let full = heard.strip_suffix(context.as_slice());
        if self.token == "哈" {
            // boundary() has already checked a separate aspirated onset.
            return readback == [Sound::Han("a")] && matches!(full, Some([Sound::Han("a" | "ha")]));
        }
        matches!(self.kind, Isolation::Laughter(_))
            && readback.is_empty()
            && full.is_some_and(|prefix| prefix.is_empty() || prefix == target.expected)
    }
}

/// Every request starts with the unmodified prompt and seed. The temporary
/// continuation is restricted to packaged references. For isolated laughs,
/// try that before loading more seeds that usually produce silence.
pub fn takes<'a>(
    text: &'a str,
    target: Option<&Target>,
    alternate: bool,
) -> Vec<(Take, Option<Isolated<'a>>)> {
    let mut plan = vec![(Take::Original(0), None)];
    let Some(target) = target else { return plan };
    plan.extend([1, 2].map(|offset| (Take::Original(offset), None)));
    if !alternate {
        plan.extend([3, 4].map(|offset| (Take::Original(offset), None)));
        return plan;
    }
    let isolated = Isolated::new(text);
    let early = isolated.is_some_and(|clip| clip.chuckle());
    let clips = isolated
        .into_iter()
        .flat_map(Isolated::takes)
        .map(|(take, clip)| (take, Some(clip)));
    let offsets: &[u64] = if target.has_foreign_word() {
        &[0, 1, 2, 6, 4, 7]
    } else if spaced_interjections(text).is_some() {
        &[2, 1, 0, 3]
    } else {
        &[0, 1, 2, 3]
    };
    let backups = offsets.iter().map(|&seed| (Take::Alternate(seed), None));
    if early {
        plan.extend(clips);
        plan.extend(backups);
    } else {
        plan.extend(backups);
        plan.extend(clips);
    }
    plan
}

#[derive(Clone, Debug)]
pub struct Target {
    expected: Vec<Sound>,
    laughs: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Score {
    pub reject: bool,
    pub errors: usize,
}

impl Target {
    pub fn new(text: &str) -> Option<Self> {
        let expected = sounds(text);
        if !expected.iter().any(|u| !matches!(u, Sound::Foreign(_))) {
            return None;
        }
        let trimmed = text.trim_start();
        let count = trimmed.chars().take_while(|c| *c == '哈').count();
        let laughs = if (1..=6).contains(&count)
            && expected.len() >= count + 2
            && trimmed
                .chars()
                .nth(count)
                .is_some_and(|c| !c.is_alphanumeric())
            && expected.iter().all(|s| !matches!(s, Sound::Foreign(_)))
        {
            count
        } else {
            0
        };
        Some(Self { expected, laughs })
    }

    /// A homophone may be a transcript spelling error, but it can also
    /// conceal an indistinct consonant or the wrong tone. Prefer a take
    /// which the recognizer can spell without losing those distinctions.
    pub fn rank(&self, source: &str, transcript: &str) -> Score {
        let mut score = self.compare(transcript);
        if !score.reject && !self.has_foreign_word() {
            let han = |s: &str| {
                text_normalize_zh(s)
                    .chars()
                    .filter(|c| c.to_pinyin().is_some())
                    .collect::<Vec<_>>()
            };
            let expected = han(source);
            let heard = han(transcript);
            if expected.len() == heard.len() {
                let changes = expected.iter().zip(&heard).filter(|(a, b)| a != b).count();
                score.errors = score.errors.max(changes);
            }
        }
        score
    }

    /// Very short lexical phrases can be recognized by context even when
    /// the final vowel has merged into the preceding syllable. Compare a
    /// second reading without the end padding. This changes preference only:
    /// it cannot turn a rejected padded transcript into an accepted one.
    pub fn short_phrase(&self) -> bool {
        (2..=3).contains(&self.expected.len())
            && !self.has_foreign_word()
            && self.expected.windows(2).any(|pair| pair[0] != pair[1])
    }

    pub fn recheck_short(&self, mut padded: Score, raw: &str) -> Score {
        if !padded.reject && self.short_phrase() && self.compare(raw).reject {
            padded.errors = padded.errors.saturating_add(2);
        }
        padded
    }

    pub fn settled(&self, differences: usize, take_index: usize) -> bool {
        differences == 0 || (take_index >= 2 && differences == 1 && !self.has_foreign_word())
    }

    pub fn has_foreign_word(&self) -> bool {
        self.expected.iter().any(|s| matches!(s, Sound::Foreign(_)))
    }

    /// Only use an unpadded reading when it is better. A repeated phrase
    /// or a Mandarin substitution must not become a near-match by virtue
    /// of a short English vowel being omitted on the second pass.
    pub fn recheck_mixed(&self, padded: &str, first: Score, raw: &str) -> Score {
        let next = self.compare(raw);
        if next.reject || (!first.reject && first.errors <= next.errors) {
            return first;
        }
        let heard = sounds(padded);
        if new_loop(&self.expected, &heard) {
            return first;
        }
        let han = |s: &&Sound| !matches!(s, Sound::Foreign(_));
        if next.errors == 0
            || self
                .expected
                .iter()
                .filter(han)
                .eq(heard.iter().filter(han))
        {
            next
        } else {
            first
        }
    }

    /// SenseVoice often omits laughter entirely. Accept that discrepancy
    /// only after the body matches exactly when heard in isolation. A quiet
    /// initial syllable may merge with a laugh in the first transcript.
    pub fn laugh_tail<'a>(
        &self,
        transcript: &str,
        samples: &'a [f32],
        rate: u32,
    ) -> Option<(&'a [f32], Self)> {
        let count = self.laughs;
        let body = self.expected.get(count..)?;
        let heard = sounds(transcript);
        // Only admit a candidate for the second pass, never approve it here.
        if count == 1 {
            if heard != body && heard.strip_prefix(&[Sound::Han("a")]) != Some(body) {
                return None;
            }
        } else if count == 0
            || heard.len() < 2
            || heard.len() + 1 < body.len()
            || !body.ends_with(&heard)
        {
            return None;
        }
        let (boundary, _) = laugh_boundary(samples, rate, count)?;
        if count == 1 && !has_aspirated_onset(&samples[..boundary], rate) {
            return None;
        }
        Some((
            &samples[boundary..],
            Self {
                expected: self.expected[count..].to_vec(),
                laughs: 0,
            },
        ))
    }

    pub fn compare(&self, transcript: &str) -> Score {
        let heard = sounds(transcript);
        let n = self.expected.len();
        if heard.is_empty() || heard.len() > n.saturating_mul(3) + 8 {
            return Score {
                reject: true,
                errors: n.max(heard.len()),
            };
        }
        let edits = align(&self.expected, &heard);
        // A similarly sized phrase can still have a wrong word ("脚上"
        // instead of "脚下"). Permit only explicit ASR variants above.
        Score {
            reject: edits.gaps != 0
                || edits.total != 0
                || ((edits.total + edits.uncertain) > 0
                    && (new_loop(&self.expected, &heard) || new_loop(&heard, &self.expected))),
            errors: edits.total + edits.uncertain,
        }
    }
}

/// Check neighbouring lexical passages again with the acoustic context
/// they will have at playback. Laughter and mixed-language speech rely on
/// separate checks which cannot be reconstructed from a text-only join.
pub struct Join {
    left: Target,
    both: Target,
}

impl Join {
    pub fn new(left: &str, right: &str) -> Option<Self> {
        let a = Target::new(left)?;
        let b = Target::new(right)?;
        if [&a, &b]
            .iter()
            .any(|t| t.laughs > 0 || t.has_foreign_word())
            || [left, right].iter().any(|s| Isolated::new(s).is_some())
        {
            return None;
        }
        let mut both = a.clone();
        both.expected.extend(b.expected);
        Some(Self { left: a, both })
    }

    /// Locate the first uncertain passage. A correct prefix, including
    /// a deliberate repetition, must not be synthesized or played twice.
    pub fn retry(&self, transcript: &str) -> Option<usize> {
        if !self.both.compare(transcript).reject {
            return None;
        }
        let prefix = &self.left.expected;
        let heard = sounds(transcript);
        let intact = heard.get(..prefix.len()).is_some_and(|head| {
            let edits = align(prefix, head);
            edits.total == 0 && edits.gaps == 0
        });
        Some(usize::from(intact))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(text: &str, heard: &str) -> Score {
        Target::new(text).unwrap().compare(heard)
    }

    #[test]
    fn isolated_context_requires_both_sides_of_a_real_pause() {
        for text in [
            "",
            "好吧",
            "嗯嗯。",
            "再见！",
            "哈，你好",
            "哦，原来如此。",
            "7",
            "哈哈哈哈哈哈哈",
        ] {
            assert!(Isolated::new(text).is_none(), "{text}");
        }
        let single = Isolated::new("哦。").unwrap();
        let t = Target::new("哦。").unwrap();
        assert!(single.matches(&t, "哦", "你好呀", "哦你好呀"));
        assert!(!single.matches(&t, "啊", "你好呀", "哦你好呀"));
        assert!(!single.matches(&t, "哦", "好呀", "哦你好呀"));
        assert!(!single.matches(&t, "哦你", "好呀", "哦你好呀"));
        assert!(single.boundary(&[1.; 100], 50).is_none());
        let triple = Isolated::new("哈哈哈！").unwrap();
        let t = Target::new("哈哈哈！").unwrap();
        assert!(triple.matches(&t, "", "你好呀", "你好呀"));
        assert!(triple.matches(&t, "", "你好呀", "哈哈哈你好呀"));
        assert!(!triple.matches(&t, "", "你好呀", "哈哈你好呀"));
        assert!(!triple.matches(&t, "", "你好呀", "哈哈哈哈你好呀"));
        assert!(!triple.matches(&t, "萨得哈", "你好呀", "你好呀"));
        assert!(!triple.matches(&t, "", "你好呀", "萨得哈你好呀"));
        assert!(!triple.matches(&t, "哈哈", "你好呀", "你好呀"));
        assert!(!triple.matches(&t, "哈哈哈", "你好呀呀", "你好呀呀"));
    }

    #[test]
    fn takes_always_start_verbatim_and_limit_custom_voices() {
        let text = "哈哈。";
        let t = Target::new(text).unwrap();
        assert_eq!(takes(text, None, true).len(), 1);
        let custom = takes(text, Some(&t), false);
        assert_eq!(custom.len(), 5);
        for (i, (voice, clip)) in custom.iter().enumerate() {
            assert_eq!(*voice, Take::Original(i as u64));
            assert!(clip.is_none());
        }
        let bundled = takes(text, Some(&t), true);
        assert!(bundled[..3].iter().all(|(_, clip)| clip.is_none()));
        assert!(bundled[3].1.is_some_and(|clip| clip.chuckle()));
        assert_eq!(bundled.len(), 13);
        let text = "你好，欢迎回来。";
        let plan = takes(text, Target::new(text).as_ref(), true);
        assert_eq!(plan.len(), 7);
        assert!(plan.iter().all(|(_, clip)| clip.is_none()));
    }

    #[test]
    fn retry_checks_its_own_continuation_and_preserves_the_full_token() {
        let target = Target::new("哈哈！").unwrap();
        let takes = Isolated::new("哈哈！").unwrap().takes();
        assert_eq!(takes.len(), 6);
        for (_, take) in takes {
            assert!(take.phrase().starts_with("哈哈，"));
            assert!(take.matches(&target, "哈哈", take.context, ""));
            assert!(!take.matches(&target, "哈", take.context, ""));
            assert!(!take.matches(&target, "哈哈", "无关的话", ""));
        }
        assert_eq!(Isolated::new("好。").unwrap().takes().len(), 3);
    }

    #[test]
    fn trim_internal_silence_without_touching_either_syllable() {
        let mut pcm = vec![0.0; 32];
        pcm.extend([0.9, 0.5, 0.02]);
        pcm.extend([0.0; 63]);
        pcm.extend([0.02, 0.4, 0.8]);
        pcm.extend([0.0; 42]);
        let versions: Vec<_> = hesitation_variants(&pcm, 50).collect();
        assert_eq!(versions.len(), 3);
        for (variant, keep) in versions.iter().zip([18, 24, 12]) {
            assert_eq!(variant.len(), 32 + 3 + keep + 3 + 42);
            assert_eq!(&variant[..35], &pcm[..35]);
            assert_eq!(&variant[35 + keep..], &pcm[98..]);
        }
        shorten_hesitation(&mut pcm, 50, 12);
        assert_eq!(pcm.len(), 32 + 3 + 12 + 3 + 42);
        assert_eq!(&pcm[32..35], &[0.9, 0.5, 0.02]);
        assert_eq!(&pcm[47..50], &[0.02, 0.4, 0.8]);
        let original = pcm.clone();
        shorten_hesitation(&mut pcm, 50, 12);
        assert_eq!(pcm, original);
        assert_eq!(hesitation_variants(&pcm, 50).count(), 1);
    }

    #[test]
    fn only_repeated_interjections_get_a_retry_pause() {
        assert_eq!(spaced_interjections("嗯嗯。").as_deref(), Some("嗯，嗯。"));
        assert_eq!(spaced_interjections("嗯，嗯。"), None);
        assert_eq!(spaced_interjections("嗯嗯，我在。"), None);
        assert_eq!(spaced_interjections("好好好。"), None);
    }

    #[test]
    fn omitted_laugh_needs_exact_burst_count_pause_and_complete_body() {
        let target = Target::new("哈哈哈，你好呀。").unwrap();
        let audio = |bursts: usize, pause: usize| {
            let mut pcm = vec![0.0; 5];
            for _ in 0..bursts {
                pcm.extend([0.1, 0.6, 1.0, 0.5, 0.1, 0.0, 0.0]);
            }
            pcm.extend(vec![0.0; pause]);
            pcm.extend([1.0; 30]);
            pcm
        };
        let input = audio(3, 15);
        let (tail, phrase) = target.laugh_tail("你好呀", &input, 50).unwrap();
        assert!(tail.len() < input.len());
        assert_eq!(phrase.compare("你好呀").errors, 0);
        assert!(phrase.compare("好呀").reject);
        let (_, retry) = target.laugh_tail("好呀", &input, 50).unwrap();
        assert!(retry.compare("好呀").reject);
        assert!(target.laugh_tail("你呀", &input, 50).is_none());
        assert!(target.laugh_tail("你好呀呀", &input, 50).is_none());
        assert!(target.laugh_tail("你好呀", &audio(2, 15), 50).is_none());
        assert!(target.laugh_tail("你好呀", &audio(4, 15), 50).is_none());
        assert!(target.laugh_tail("你好呀", &audio(3, 0), 50).is_none());
        assert!(Target::new("快快快，你好呀")
            .unwrap()
            .laugh_tail("你好呀", &input, 50)
            .is_none());
    }

    #[test]
    fn single_ha_needs_both_breath_and_voice_and_an_exact_tail() {
        let rate = 16_000;
        let mut state = 23u32;
        let noise: Vec<f32> = (0..1600)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
            .collect();
        let vowel: Vec<f32> = (0..3200)
            .map(|n| (std::f32::consts::TAU * 250.0 * n as f32 / rate as f32).sin())
            .collect();
        let mut ha = noise.clone();
        ha.extend_from_slice(&vowel);
        assert!(has_aspirated_onset(&ha, rate));
        assert!(!has_aspirated_onset(&vowel, rate));
        assert!(!has_aspirated_onset(&noise, rate));
        assert!(!has_aspirated_onset(&[0.; 1600], rate));
        let target = Target::new("哈，这主意不错。").unwrap();
        assert!(target.compare("啊这主意不错").reject);
        ha.extend([0.; 4000]);
        ha.extend_from_slice(&vowel);
        assert!(target.laugh_tail("啊这主意不错", &ha, rate).is_some());
        assert!(target.laugh_tail("这主意不错", &ha, rate).is_some());
        assert!(target.laugh_tail("啊这主意不错错", &ha, rate).is_none());
        assert!(target
            .laugh_tail("啊这主意不错", &ha[1600..], rate)
            .is_none());
        assert!(Target::new("哈密瓜真甜")
            .unwrap()
            .laugh_tail("密瓜真甜", &ha, rate)
            .is_none());
        assert!(Target::new("哈。").unwrap().compare("啊").reject);
    }

    #[test]
    fn collapsed_laughter_needs_a_voiced_nucleus_per_burst_and_no_extra_words() {
        let rate = 16_000;
        let mut state = 154u32;
        let mut noise = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state as f32 / u32::MAX as f32 - 0.5
        };
        let mut make = |count, unvoiced| {
            let mut samples = vec![];
            for i in 0..count {
                samples.extend((0..1280).map(|_| noise() * 0.4));
                samples.extend((0..1920).map(|n| {
                    let envelope = (std::f32::consts::PI * n as f32 / 1920.0).sin();
                    envelope
                        * if i == unvoiced {
                            noise() * 2.0
                        } else {
                            (std::f32::consts::TAU * 245.0 * n as f32 / rate as f32).sin()
                        }
                }));
                samples.extend([0.0; 640]);
            }
            samples.extend([0.0; 3840]);
            samples.extend([0.9; 9600]);
            samples
        };
        let three = Isolated::new("哈哈哈！").unwrap();
        let good = three.boundary(&make(3, -1), rate).unwrap();
        assert!(three.confirms_chuckles(&good, "哈", "你好呀", "你好呀"));
        assert!(three.confirms_chuckles(&good, "嘿", "你好呀", "好呀"));
        assert!(!three.confirms_chuckles(&good, "哈", "好呀", "你好呀"));
        assert!(!three.confirms_chuckles(&good, "唉", "你好呀", "你好呀"));
        assert!(!three.confirms_chuckles(&good, "哈哈", "你好呀", "你好呀"));
        assert!(!three.confirms_chuckles(&good, "哈", "你好呀", "别走你好呀"));
        assert!(three.boundary(&make(2, -1), rate).is_none());
        assert!(three.boundary(&make(4, -1), rate).is_none());
        assert!(!three.boundary(&make(3, 1), rate).unwrap().chuckles);
        assert!(!Isolated::new("嘿嘿嘿").unwrap().confirms_chuckles(
            &good,
            "嘿",
            "你好呀",
            "你好呀"
        ));
    }

    #[test]
    fn rejects_partial_audio_loops_and_a_sigh() {
        assert!(score("早安", "小安").reject);
        assert!(score("小心，小心，脚下有一块石头。", "小心小心脚上有一块石头").reject);
        assert!(!score("好啦。", "好了").reject);
        assert!(score("这个不辣。", "这个不了").reject);
        assert!(score("把门拉。", "把门了").reject);
        assert!(score("呼啦圈", "呼了圈").reject);
        assert!(score("已经九点半啦。你还在写代码吗？", "二点半了你还在写代码吗").reject);
        assert!(score("已经九点半啦。你还在写代码吗？", "已经九点半了你还在写吗").reject);
        assert!(
            !score(
                "已经九点半啦。你还在写代码吗？",
                "已经九点半了你还在写代码吗"
            )
            .reject
        );
        assert_eq!(score("好啦，回家吧。", "好啦回家吧").errors, 0);
        assert!(score("晚安", "喂安").reject);
        assert!(score("你好呀，这是语音试听测试。", "你好呀").reject);
        assert!(score("快看，快看，窗外下雪了！", "快干快看窗外下雪了").reject);
        assert!(score("现在已经很晚了，早点休息吧。", "早点休息吧").reject);
        assert!(score("你好，欢迎回来。", "你好欢迎回来回来").reject);
        assert!(score("我才没有生气呢", "唉").reject);
        assert!(score("我在这里陪着你。", "在这里陪着你").reject);
        assert!(score("快看，快看，窗外下雪了", "快看窗外下雪了").reject);
        assert!(score("我们今晚出去散步", "我们今晚出去出去").reject);
        assert!(score("你还好吗", "").reject);
        assert!(score("是。", "不").reject);
        assert!(score("不。", "是").reject);
        assert!(score("是。", "是是").reject);
        assert!(score("今天心情很好", "今天心情很很").reject);
        assert!(score("嗨，Hello，好久不见了。", "嗨 HELLO").reject);
        assert!(score("嗨，Hello，好久不见了。", "嗨 HELLO HELLO 好久不见了").reject);
        assert!(score("今天学了 Rust。", "今天学了").reject);
        assert!(score("今天学了 Rust。", "今天学了哇").reject);
        assert!(score("今天学了 Rust。", "今天学了 MUST").reject);
    }

    #[test]
    fn mixed_words_keep_all_letters_and_the_surrounding_mandarin() {
        let cpu = "今天把 CPU 和 GPU 都调好了。";
        for heard in ["今天把 C P U 和 G PU 都调好了", "今天把CPU和GPU都调好了"] {
            assert_eq!(
                score(cpu, heard),
                Score {
                    reject: false,
                    errors: 0
                }
            );
        }
        for heard in [
            "今天把 CU 和 GPU 都调好了",
            "今天把 CPU 和 GPU U 都调好了",
            "今天把 CPU U 和 GPU 都调好了",
            "今天把西饼和这饼都调好了",
            "今天把CPU GPU都调好了",
        ] {
            assert!(score(cpu, heard).reject, "{heard}");
        }
        let rust = "我想用 Rust 重构这个项目。";
        assert_eq!(
            score(rust, "我想用 RST 重构这个项目"),
            Score {
                reject: false,
                errors: 1
            }
        );
        for heard in [
            "我想用 RST 重这个项目",
            "我想用 RST 重构构这个项目",
            "我想用哇重构这个项目",
            "我想用 MUST 重构这个项目",
            "我想用 RUSS 重构这个项目",
            "我想用 REST 重构这个项目",
        ] {
            assert!(score(rust, heard).reject, "{heard}");
        }
        assert!(score("请把 WiFi 打开。", "先把 WIFI 打开").reject);
        assert!(score("打开 VS Code。", "打开 VERSUS CODE").reject);
        assert!(score("试试 Hello Hello。", "试试 HELLO").reject);
        assert!(score("试试 Hello。", "试试 HELLO HELLO").reject);
        assert!(score("试试 Hello。", "试试 HELLO 又").reject);
    }

    #[test]
    fn padding_cannot_explain_loops_or_forgive_missing_words() {
        let check = |s: &str, padded: &str, raw: &str| {
            let target = Target::new(s).unwrap();
            target.recheck_mixed(padded, target.compare(padded), raw)
        };
        let t = "启动 CPU 测试。";
        assert_eq!(check(t, "启动 CU 测试", "启动 C P U 测试").errors, 0);
        assert!(check(t, "启动 CPU 测试测试", "启动 C P U 测试").reject);
        assert!(check(t, "启动 CU 测试", "启动 CPU 试").reject);
        assert!(check("我用 Rust 重构", "我用 RS 构", "我用 RST 重构").reject);
        assert!(check("我用 Rust 重构", "我用 RS 重构", "我用 WAST 重构").reject);
    }

    #[test]
    fn pronunciation_retry_only_changes_boundaries() {
        assert_eq!(
            mixed_retry("今天把 CPU 和 GPU 都调好了。").unwrap(),
            "今天把 C P U 和 G P U 都调好了。"
        );
        assert!(mixed_retry("请把 WiFi 打开。").is_none());
        assert_eq!(
            mixed_retry("打开电脑，启动 VS Code。").unwrap(),
            "打开电脑，启动 V S Code。"
        );
        assert_eq!(
            mixed_retry("我想用 Rust 重构这个项目。").unwrap(),
            "我想用 Rust，重构这个项目。"
        );
        assert!(mixed_retry("今天学了Rust，明天还要继续。").is_none());
        assert!(mixed_retry("不要拆开这个词。").is_none());
        let text = "请把 WiFi 打开。";
        let isolated = Isolated::new(text).unwrap();
        let target = Target::new(text).unwrap();
        let head = "请把 WIFI 打开";
        let whole = "请把 WIFI 打开好吗";
        assert!(isolated.matches(&target, head, "好吗", whole));
        assert!(!isolated.matches(&target, "先把 WIFI 打开", "好吗", whole));
        assert!(!isolated.matches(&target, head, "吗", whole));
        assert!(!isolated.matches(&target, head, "好吗", "把 WIFI 打开好吗"));
        assert!(!isolated.matches(&target, "请把 WIFI 打开好", "吗", whole));
        assert!(Isolated::new("only English.").is_none());
        assert!(Isolated::new("请把 WiFi 打开，再试。").is_none());
    }

    #[test]
    fn deliberate_repetition_homophones_erhua_and_numbers_are_spoken() {
        for (text, heard) in [
            ("慢慢来，别着急。", "慢慢来别着急"),
            ("快看，快看，窗外下雪了！", "快看快看窗外下雪了"),
            ("好好好，我知道啦。", "好好好我知道啦"),
            ("这是语音试听测试。", "这是语音视听测试"),
            ("等会儿见。", "等会见"),
            (
                "把音量调到50%，然后等10分钟。",
                "把音量调到百分之五十然后等十分钟",
            ),
            ("这是 Rust 版本的桌面宠物。", "这是RUST版本的桌面宠物"),
        ] {
            assert_eq!(
                score(text, heard),
                Score {
                    reject: false,
                    errors: 0
                },
                "{text}"
            );
        }
        assert!(score("我儿子放学了", "我子放学了").reject);
    }

    #[test]
    fn failed_take_retries_two_complete_clauses_without_replaying_the_start() {
        let sentence = "小心，小心，脚下有一块石头。";
        let left = "小心，小心，";
        let right = "脚下有一块石头。";
        assert_eq!(retry_split(sentence), Some((left, right)));
        assert_eq!(retry_split("金额是1,000元。"), None);
        assert_eq!(retry_split("好的，好的。"), None);
        assert_eq!(retry_split("你好呀，Hello!"), None);
        let mut calls = Vec::new();
        let chunks = checked_chunks(sentence, |part| {
            calls.push(part.to_owned());
            Ok::<_, ()>((part != sentence).then(|| part.to_owned()))
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, [sentence, left, right]);
        assert_eq!(chunks.concat(), sentence);
        let rejected = checked_chunks(sentence, |part| Ok::<_, ()>((part == left).then_some(1)));
        assert_eq!(rejected, Ok(None), "do not play a verified prefix alone");
        let good = checked_chunks(sentence, |part| Ok::<_, ()>(Some(part.to_owned())));
        assert_eq!(good, Ok(Some(vec![sentence.to_owned()])));
        let failure = checked_chunks::<(), _>(sentence, |_| Err("decoder failed"));
        assert_eq!(failure, Err("decoder failed"));
    }

    #[test]
    fn short_phrases_prefer_both_readings_without_forgiving_a_missing_syllable() {
        let target = Target::new("晚安。").unwrap();
        let full = target.compare("晚安");
        let missing = target.compare("晚");
        let ambiguous = target.recheck_short(full, "晚");
        assert!(!ambiguous.reject);
        assert!(!target.settled(ambiguous.errors, 2));
        assert!(target.recheck_short(full, "晚安").errors < ambiguous.errors);
        assert!(target.recheck_short(missing, "晚安").reject);
        assert!(Target::new("明天见").unwrap().short_phrase());
        for text in ["哦", "嗯嗯", "哈哈哈", "好好好", "我用Rust", "欢迎回来"] {
            assert!(!Target::new(text).unwrap().short_phrase(), "{text}");
        }
    }

    #[test]
    fn homophones_rank_below_unambiguous_takes_without_losing_valid_speech() {
        let source = "你好呀，这是语音试听测试。";
        let t = Target::new(source).unwrap();
        assert_eq!(t.rank(source, "你好呀这是语音试听测试").errors, 0);
        let similar = t.rank(source, "你好呀这是语音试听测事");
        assert!(!similar.reject && similar.errors == 1);
        assert!(!t.settled(similar.errors, 0));
        assert!(t.settled(similar.errors, 2));
        let question = "你还在写代码吗？";
        let q = Target::new(question).unwrap();
        let ambiguous = q.rank(question, "你还在携带妈妈");
        assert!(!ambiguous.reject && ambiguous.errors >= 2);
        assert!(!q.settled(ambiguous.errors, 2));
        assert!(q.settled(q.rank(question, "你还在写代码吗").errors, 3));
        assert!(t.rank(source, "你好呀这是语音试听测").reject);
        assert!(t.rank(source, "你好呀这是语音试听测试测试").reject);
        let digits = "电量还有50%。";
        assert_eq!(
            Target::new(digits)
                .unwrap()
                .rank(digits, "电量还有百分之五十")
                .errors,
            0
        );
    }

    #[test]
    fn joined_passages_catch_a_changed_word_and_cross_boundary_repetitions() {
        let review = Join::new("已经九点半啦。你还在写代码吗？", "快看，快看。").unwrap();
        assert_eq!(review.retry("已经九点半了你还在写代码吗快看快看"), None);
        assert_eq!(review.retry("已经九点半了你还在携带忙吗快看快看"), Some(0));
        assert_eq!(review.retry("已经九点半了你还在写代码吗快看"), Some(1));
        assert_eq!(
            review.retry("已经九点半了你还在写代码吗吗快看快看"),
            Some(1)
        );
        assert_eq!(review.retry(""), Some(0));
        assert!(Join::new("哈哈。", "明天见。").is_none());
        assert!(Join::new("你好。", "打开 VS Code").is_none());
        assert!(Join::new("Hello!", "明天见。").is_none());
    }

    #[test]
    fn short_greeting_stays_with_the_sentence_and_long_text_roundtrips() {
        let phrase = "你好呀，这是语音试听测试。";
        assert_eq!(passages(phrase), vec![phrase]);
        let long = format!(
            "{phrase}{}\n等一下，别着急。",
            "你可以慢慢听，我会一直在这里。".repeat(15)
        );
        let sliced = passages(&long);
        assert!(sliced.len() > 1);
        assert_eq!(sliced.concat(), long);
        assert!(sliced
            .iter()
            .all(|s| !s.is_empty() && s.chars().filter(|c| c.is_alphanumeric()).count() <= 36));
        for token in ["50.25%", "2026-12-28", "Rust", "8:30"] {
            let crossing = format!("{}{}然后继续读下去", "字".repeat(35), token);
            let sliced = passages(&crossing);
            assert_eq!(sliced.concat(), crossing);
            assert!(sliced.iter().any(|s| s.contains(token)), "{sliced:?}");
        }
        let unbroken = "字".repeat(120);
        assert_eq!(passages(&unbroken).concat(), unbroken);
    }
}

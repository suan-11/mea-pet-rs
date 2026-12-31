//! Feed precomputed pronunciation to the bundled multilingual Mea model.
//! Sherpa treats this particular checkpoint as a Chinese lexicon model and
//! rejects its direct phoneme API. The staged lexicon keeps the Chinese rows
//! and aliases U+E001..U+E042 to tokens 1..66. Never write to a voice pack.
mod english;
#[cfg(feature = "vits-japanese")]
mod japanese;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) struct Pronunciation {
    pub lexicon: PathBuf,
    symbols: HashMap<char, char>,
    english: Option<english::English>,
    #[cfg(feature = "vits-japanese")]
    japanese: Option<japanese::Japanese>,
}

impl Pronunciation {
    pub fn discover(dir: &Path) -> Option<Self> {
        let lexicon = dir.join("lexicon-ipa.txt");
        let extended = std::fs::read_to_string(&lexicon).ok()?;
        let chinese = std::fs::read_to_string(dir.join("lexicon.txt")).ok()?;
        // If a pack was replaced or only partly updated, use its own Chinese
        // lexicon and do not advertise stale phonetic mappings.
        let extension = extended
            .strip_prefix(chinese.trim_end())?
            .strip_prefix('\n')?;
        let mut aliases = extension.lines();
        let alphabet = std::fs::read_to_string(dir.join("tokens.txt")).ok()?;
        let mut symbols = HashMap::new();
        for line in alphabet.lines() {
            let (phone, number) = line.rsplit_once(' ')?;
            let id = number.parse::<u32>().ok()?;
            if (1..=66).contains(&id) {
                let alias = char::from_u32(0xe000 + id)?;
                if phone.chars().count() != 1 || aliases.next()? != format!("{alias} {phone}") {
                    return None;
                }
                symbols.insert(phone.chars().next()?, alias);
            }
        }
        if aliases.next().is_some() || symbols.len() != 66 || symbols.get(&'a') != Some(&'\u{e00a}')
        {
            return None;
        }
        let english = english::English::discover(dir.join("cmudict.rep"));
        #[cfg(feature = "vits-japanese")]
        let japanese = dir.parent().and_then(|parent| {
            japanese::Japanese::discover(parent.join("gpt-sovits").join("g2p_ja"))
        });
        Some(Self {
            lexicon,
            symbols,
            english,
            #[cfg(feature = "vits-japanese")]
            japanese,
        })
    }

    pub fn languages(&self, languages: &mut Vec<String>) {
        #[cfg(feature = "vits-japanese")]
        if self.japanese.is_some() {
            languages.push("ja".to_string());
        }
        if self.english.is_some() {
            languages.push("en".to_string());
        }
    }

    pub fn encode(&self, text: &str, language: &str) -> Result<String, String> {
        let mut phones = match language {
            "en" => self
                .english
                .as_ref()
                .ok_or("缺少英语发音词典")?
                .phones(text)?,
            #[cfg(feature = "vits-japanese")]
            "jp" => self
                .japanese
                .as_ref()
                .ok_or("缺少日语发音词典")?
                .phones(text)?,
            _ => return Err(format!("Mea VITS 不支持该语种 {language}")),
        };
        if !phones.chars().any(char::is_alphabetic) {
            return Err("没有可朗读的音素".into());
        }
        if !phones.ends_with(['.', '!', '?', ',', '…', '~', '-']) {
            phones.push('.');
        }
        // No blank or sentence separators are injected by this adapter.
        // Sherpa interleaves blanks according to the model's add_blank flag.
        phones
            .chars()
            .map(|c| {
                self.symbols
                    .get(&c)
                    .copied()
                    .ok_or_else(|| format!("Mea VITS 缺少音素 {c}"))
            })
            .collect()
    }
}

fn mark(c: char) -> Option<char> {
    match c {
        '！' | '!' => Some('!'),
        '？' | '?' => Some('?'),
        '。' | '.' => Some('.'),
        '、' | '，' | ',' | ';' | '；' | ':' | '：' | '\n' => Some(','),
        '…' => Some('…'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_only_voice_pack_does_not_advertise_extra_languages() {
        use crate::{TtsEngineKind, TtsRouter, TtsRouterConfig};
        let router = TtsRouter::new(TtsRouterConfig {
            enabled: true,
            engine: TtsEngineKind::VitsOnnx,
            vits_model_dir: Some(PathBuf::from("missing-voice-pack")),
            ..Default::default()
        });
        assert_eq!(router.supported_languages(), ["zh-CN"]);
        assert!(!router.supports_language("en"));
        assert!(!router.supports_language("ja"));
    }

    #[test]
    fn partial_update_cannot_replace_the_chinese_dictionary() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!(
            "mea-vits-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let mut alphabet = String::new();
        let mut combined = String::from("一 i\n");
        for i in 1..=66 {
            let c = if i == 10 {
                'a'
            } else {
                char::from_u32(0x400 + i).unwrap()
            };
            alphabet.push_str(&format!("{c} {i}\n"));
            combined.push_str(&format!("{} {c}\n", char::from_u32(0xe000 + i).unwrap()));
        }
        fs::write(dir.join("tokens.txt"), alphabet).unwrap();
        fs::write(dir.join("lexicon.txt"), "一 i\n").unwrap();
        fs::write(dir.join("lexicon-ipa.txt"), &combined).unwrap();
        let mut languages = vec![];
        Pronunciation::discover(&dir)
            .unwrap()
            .languages(&mut languages);
        assert!(languages.is_empty());
        fs::write(dir.join("cmudict.rep"), "A  AH0\n").unwrap();
        Pronunciation::discover(&dir)
            .unwrap()
            .languages(&mut languages);
        assert_eq!(languages, ["en"]);
        fs::write(dir.join("lexicon.txt"), "二 a\n").unwrap();
        assert!(Pronunciation::discover(&dir).is_none());
        fs::write(dir.join("lexicon.txt"), "一 i\n").unwrap();
        fs::write(
            dir.join("lexicon-ipa.txt"),
            combined.lines().take(66).collect::<Vec<_>>().join("\n"),
        )
        .unwrap();
        assert!(Pronunciation::discover(&dir).is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn language_specific_punctuation_maps_to_mea_symbols() {
        assert_eq!(
            "、。？！…！".chars().filter_map(mark).collect::<String>(),
            ",.?!…!"
        );
        assert_eq!(mark('x'), None);
    }
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

type Dictionary = HashMap<String, String>;

pub(super) struct English {
    file: PathBuf,
    dictionary: OnceLock<Result<Dictionary, String>>,
}

impl English {
    pub fn discover(file: PathBuf) -> Option<Self> {
        file.is_file().then(|| Self {
            file,
            dictionary: OnceLock::new(),
        })
    }

    pub fn phones(&self, text: &str) -> Result<String, String> {
        let dict = self
            .dictionary
            .get_or_init(|| {
                let raw = std::fs::read_to_string(&self.file)
                    .map_err(|e| format!("读取 CMUdict 失败 {e}"))?;
                let dict = parse_dictionary(&raw);
                if dict.is_empty() {
                    return Err("CMUdict 中没有可用的发音".into());
                }
                Ok(dict)
            })
            .as_ref()
            .map_err(Clone::clone)?;
        pronounce(text, dict)
    }
}

fn parse_dictionary(raw: &str) -> Dictionary {
    let mut entries = Dictionary::new();
    for line in raw.lines().filter(|l| !l.starts_with(";;;")) {
        let Some((word, arpabet)) = line.split_once(' ') else {
            continue;
        };
        if !word.bytes().all(|b| b.is_ascii_alphabetic() || b == b'\'') {
            continue;
        }
        let mut ipa = String::new();
        for phone in arpabet.split_ascii_whitespace() {
            if phone.starts_with('#') {
                break;
            }
            let Some(sound) = phone_to_ipa(phone) else {
                ipa.clear();
                break;
            };
            if phone.ends_with('1') {
                ipa.push('ˈ');
            } else if phone.ends_with('2') {
                ipa.push('ˌ');
            }
            ipa.push_str(sound);
        }
        if !ipa.is_empty() {
            entries.entry(word.to_ascii_uppercase()).or_insert(ipa);
        }
    }
    entries
}

// IPA inventory of the supplied cjke_cleaners2 model, including unstressed vowels.
fn phone_to_ipa(phone: &str) -> Option<&'static str> {
    Some(match phone.trim_end_matches(['0', '1', '2']) {
        "AA" => "ɑ",
        "AE" => "æ",
        "AH" => "ə",
        "AO" => "ɔ",
        "AW" => "aʊ",
        "AY" => "aɪ",
        "B" => "b",
        "CH" => "tʃ",
        "D" => "d",
        "DH" => "ð",
        "EH" => "ɛ",
        "ER" => "əɹ",
        "EY" => "eɪ",
        "F" => "f",
        "G" => "g",
        "HH" => "h",
        "IH" => "ɪ",
        "IY" => "i",
        "JH" => "dʒ",
        "K" => "k",
        "L" => "l",
        "M" => "m",
        "N" => "n",
        "NG" => "ŋ",
        "OW" => "oʊ",
        "OY" => "ɔɪ",
        "P" => "p",
        "R" => "ɹ",
        "S" => "s",
        "SH" => "ʃ",
        "T" => "t",
        "TH" => "θ",
        "UH" => "ʊ",
        "UW" => "u",
        "V" => "v",
        "W" => "w",
        "Y" => "j",
        "Z" => "z",
        "ZH" => "ʒ",
        _ => return None,
    })
}

fn pronounce(text: &str, dictionary: &Dictionary) -> Result<String, String> {
    const DIGITS: [&str; 10] = [
        "ZERO", "ONE", "TWO", "THREE", "FOUR", "FIVE", "SIX", "SEVEN", "EIGHT", "NINE",
    ];
    let mut out = String::new();
    let mut word = String::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphabetic() {
            word.push(c.to_ascii_uppercase());
            continue;
        }
        if matches!(c, '\'' | '’') && !word.is_empty() {
            word.push('\'');
            continue;
        }
        if !word.is_empty() {
            let key = word.trim_end_matches('\'');
            if let Some(ipa) = dictionary.get(key) {
                out.push_str(ipa);
            } else {
                // Unknown names and abbreviations should not vanish.
                for letter in key.split("").filter(|s| !s.is_empty() && *s != "'") {
                    out.push_str(dictionary.get(letter).ok_or("英语词典缺少字母发音")?);
                }
            }
            word.clear();
        }
        if let Some(n) = c.to_digit(10) {
            out.push_str(
                dictionary
                    .get(DIGITS[n as usize])
                    .ok_or("英语词典缺少数字发音")?,
            );
        } else if let Some(symbol) = super::mark(c) {
            if !out.is_empty() && !out.ends_with(symbol) {
                out.push(symbol);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_uses_primary_variants_and_preserves_contractions() {
        let dict = parse_dictionary(
            ";;; heading\nDON'T  D OW1 N T\nDON'T(1)  D OW1 N\nGO  G OW1\nBROKEN  AAZ\n",
        );
        assert_eq!(pronounce("Don’t go!", &dict).unwrap(), "dˈoʊntgˈoʊ!");
        assert!(!dict.contains_key("BROKEN"));
        assert!(!dict.contains_key("DON'T(1)"));
    }

    #[test]
    fn unknown_words_and_digits_are_spelled_out() {
        let dict = parse_dictionary("X  EH1 K S\nZ  Z IY1\nTWO  T UW1\n");
        assert_eq!(pronounce("XZ2...", &dict).unwrap(), "ˈɛkszˈitˈu.");
        assert!(pronounce("Y", &dict).is_err());
    }
}

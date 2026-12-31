//! Japanese branch of the original cjke_cleaners2 frontend. OpenJTalk-style
//! context labels come from a local NAIST-JDic through Rust's jpreprocess.
use jpreprocess::{DefaultTokenizer, JPreprocess, SystemDictionaryConfig};
use std::path::PathBuf;
use std::sync::OnceLock;

pub(super) struct Japanese {
    dir: PathBuf,
    frontend: OnceLock<Result<JPreprocess<DefaultTokenizer>, String>>,
}

impl Japanese {
    pub fn discover(dir: PathBuf) -> Option<Self> {
        let names = [
            "metadata.json",
            "dict.da",
            "dict.vals",
            "dict.words",
            "dict.wordsidx",
            "matrix.mtx",
            "char_def.bin",
            "unk.bin",
        ];
        names
            .iter()
            .all(|name| dir.join(name).is_file())
            .then(|| Self {
                dir,
                frontend: OnceLock::new(),
            })
    }

    pub fn phones(&self, text: &str) -> Result<String, String> {
        let frontend = self
            .frontend
            .get_or_init(|| {
                SystemDictionaryConfig::File(self.dir.clone())
                    .load()
                    .map(|dict| JPreprocess::with_dictionaries(dict, None))
                    .map_err(|e| format!("加载 NAIST-JDic 失败 {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)?;
        let mut result = String::new();
        let mut phrase = String::new();
        for c in text.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || matches!(c, 'ー' | '々') {
                phrase.push(c);
                continue;
            }
            if matches!(c, '%' | '％') {
                phrase.push_str("パーセント");
                continue;
            }
            if !phrase.is_empty() {
                let labels = frontend
                    .extract_fullcontext(&phrase)
                    .map_err(|e| format!("日语注音失败 {e}"))?;
                for (i, label) in labels.iter().enumerate() {
                    let Some(current) = label.phoneme.c.as_deref() else {
                        continue;
                    };
                    if matches!(current, "sil" | "pau") {
                        continue;
                    }
                    let next = labels.get(i + 1);
                    let next_phone = next.and_then(|n| n.phoneme.c.as_deref()).unwrap_or("sil");
                    result.push_str(ipa(current, next_phone)?);
                    if let (Some(mora), Some(next_mora)) =
                        (label.mora.as_ref(), next.and_then(|n| n.mora.as_ref()))
                    {
                        let pos = mora.position_forward;
                        let following = next_mora.position_forward;
                        if mora.position_backward == 1 && following == 1 {
                            continue;
                        } else if mora.relative_accent_position == 0
                            && following == pos.saturating_add(1)
                        {
                            result.push('↓');
                        } else if pos == 1 && following == 2 {
                            result.push('↑');
                        }
                    }
                }
                phrase.clear();
            }
            if let Some(mark) = super::mark(c) {
                if !result.is_empty() && !result.ends_with(mark) {
                    result.push(mark);
                }
            }
        }
        Ok(result)
    }
}

// Handle geminates and the moraic nasal before converting the next consonant.
fn ipa<'a>(phone: &'a str, next: &str) -> Result<&'a str, String> {
    let initial = next.chars().next().unwrap_or_default();
    Ok(match phone {
        "cl" => match initial {
            'k' | 'g' => "k#",
            't' | 'd' | 'j' | 'c' => "t#",
            's' => "s",
            'p' | 'b' => "p#",
            _ => "Q",
        },
        "N" => match initial {
            'p' | 'b' | 'm' => "m",
            'c' | 'j' => "n^",
            't' | 'd' | 'n' => "n",
            'k' | 'g' => "ŋ",
            _ => "N",
        },
        "n" if next == "i" => "n^",
        "h" if next == "i" => "ç",
        "a" | "i" | "e" | "o" | "k" | "g" | "s" | "z" | "t" | "d" | "n" | "h" | "b" | "p" | "m"
        | "w" | "v" | "ts" | "kw" | "gw" => phone,
        "u" => "ɯ",
        "I" => "i*",
        "U" => "ɯ*",
        "E" => "e*",
        "A" => "a*",
        "O" => "o*",
        "j" => "dʑ",
        "sh" => "ʃ",
        "ch" => "tʃ",
        "r" => "ɾ",
        "f" => "ɸ",
        "y" => "j",
        "ny" => "n^",
        "hy" => "ç",
        "ry" => "ɾj",
        "ky" => "kj",
        "gy" => "gj",
        "py" => "pj",
        "by" => "bj",
        "my" => "mj",
        "ty" => "tj",
        "dy" => "dj",
        _ => return Err(format!("未知的日语音素 {phone}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn japanese_context_controls_nasals_and_stops() {
        assert_eq!(ipa("N", "k").unwrap(), "ŋ");
        assert_eq!(ipa("N", "p").unwrap(), "m");
        assert_eq!(ipa("N", "sil").unwrap(), "N");
        assert_eq!(ipa("cl", "ch").unwrap(), "t#");
        assert_eq!(ipa("ch", "i").unwrap(), "tʃ");
        assert_eq!(ipa("h", "i").unwrap(), "ç");
        assert_eq!(ipa("U", "k").unwrap(), "ɯ*");
        assert!(ipa("missing", "n").is_err());
    }
}

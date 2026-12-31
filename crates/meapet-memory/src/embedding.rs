//! Chinese FTS5 tokenization via `jieba-rs`, dense f32 vector helpers,
//! and legacy sparse 2048-dim hash embeddings kept for backwards compatibility.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use jieba_rs::Jieba;

/// Sparse embedding dimension (kept for legacy Schema v5/v6 compatibility).
pub const VECTOR_DIM: usize = 2048;

static JIEBA: OnceLock<Jieba> = OnceLock::new();

pub fn jieba() -> &'static Jieba {
    JIEBA.get_or_init(Jieba::new)
}

/// Common Chinese/English conversational stop words skipped when constructing FTS5 MATCH queries.
const FTS_STOP_WORDS: &[&str] = &[
    "的",
    "了",
    "吗",
    "呢",
    "啊",
    "呀",
    "吧",
    "嘛",
    "哦",
    "嗯",
    "哈",
    "嘿",
    "喂",
    "就",
    "都",
    "也",
    "很",
    "太",
    "真",
    "好",
    "是",
    "在",
    "有",
    "和",
    "与",
    "跟",
    "被",
    "把",
    "给",
    "对",
    "向",
    "从",
    "到",
    "着",
    "过",
    "这",
    "那",
    "这个",
    "那个",
    "什么",
    "怎么",
    "为什么",
    "怎么了",
    "the",
    "a",
    "an",
    "is",
    "are",
    "was",
    "were",
    "to",
    "of",
    "in",
    "on",
    "for",
    "and",
    "or",
    "it",
    "this",
    "that",
    "i",
    "you",
    "me",
    "my",
    "your",
];

fn is_meaningful_token_char(ch: char) -> bool {
    ch.is_alphanumeric() || is_cjk(ch)
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0xAC00..=0xD7AF
    )
}

/// Tokenizes text using `jieba-rs` search mode into space-delimited tokens for SQLite FTS5.
/// Also preserves CJK bigrams for rare proper nouns so substring-like lookups still match.
pub fn tokenize_for_fts(text: &str) -> String {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return String::new();
    }

    let lowered = cleaned.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for raw in jieba().cut_for_search(&lowered, true) {
        let tok: String = raw
            .chars()
            .filter(|&c| is_meaningful_token_char(c))
            .collect();
        if !tok.is_empty() {
            out.push(tok);
        }
    }

    // Add CJK 2-char shingles for out-of-vocabulary nicknames/slang
    let chars: Vec<char> = lowered.chars().collect();
    for win in chars.windows(2) {
        if is_cjk(win[0]) && is_cjk(win[1]) {
            let mut bigram = String::with_capacity(6);
            bigram.push(win[0]);
            bigram.push(win[1]);
            out.push(bigram);
        }
    }

    out.join(" ")
}

/// Builds a safe SQLite FTS5 `MATCH` expression from a user query string.
/// Each token is double-quoted so FTS5 operators (`*`, `NOT`, `NEAR`, `:`, `-`) cannot inject syntax errors.
pub fn build_fts5_match_query(query: &str) -> Option<String> {
    let cleaned = query.trim();
    if cleaned.is_empty() {
        return None;
    }

    let lowered = cleaned.to_lowercase();
    let mut seen = HashSet::new();
    let mut tokens: Vec<String> = Vec::new();

    for raw in jieba().cut_for_search(&lowered, true) {
        let tok: String = raw
            .chars()
            .filter(|&c| is_meaningful_token_char(c))
            .collect();
        if tok.is_empty() {
            continue;
        }
        if FTS_STOP_WORDS.contains(&tok.as_str()) {
            continue;
        }
        // Skip single ASCII letters when longer words exist
        if tok.len() == 1 && tok.is_ascii() {
            continue;
        }
        if seen.insert(tok.clone()) {
            tokens.push(tok);
            if tokens.len() >= 18 {
                break;
            }
        }
    }

    // Fallback: if all tokens were stop words, keep any meaningful CJK/alnum token
    if tokens.is_empty() {
        for raw in jieba().cut(&lowered, false) {
            let tok: String = raw
                .chars()
                .filter(|&c| is_meaningful_token_char(c))
                .collect();
            if !tok.is_empty() && seen.insert(tok.clone()) {
                tokens.push(tok);
                if tokens.len() >= 8 {
                    break;
                }
            }
        }
    }

    if tokens.is_empty() {
        return None;
    }

    let escaped: Vec<String> = tokens
        .into_iter()
        .map(|t| format!("\"{}\"", t.replace('"', "")))
        .collect();
    Some(escaped.join(" OR "))
}

/// Encodes a dense `f32` embedding vector as compact little-endian bytes for SQLite `BLOB`.
pub fn encode_dense_f32(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &v in vec {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decodes little-endian `BLOB` bytes back into a dense `f32` vector.
pub fn decode_dense_f32(bytes: &[u8]) -> Vec<f32> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return Vec::new();
    }
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

/// Computes cosine similarity between two dense `f32` vectors.
pub fn cosine_similarity_dense(a: &[f32], b: &[f32]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        norm_a += xf * xf;
        norm_b += yf * yf;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        return 0.0;
    }
    (dot / denom).clamp(-1.0, 1.0)
}

/// Exact legacy rolling hash:
/// `h = (h * 31 + ch as u32) & 0xFFFF_FFFF; idx = h % 2048`.
pub fn token_hash(token: &str) -> usize {
    let mut h: u32 = 0;
    for ch in token.chars() {
        h = h.wrapping_mul(31).wrapping_add(ch as u32);
    }
    (h as usize) % VECTOR_DIM
}

/// Computes a sorted, L2-normalized sparse embedding:
/// - `jieba-rs` word tokens receive weight `1.0`
/// - Every non-whitespace Unicode scalar receives weight `0.5`
pub fn compute_embedding(text: &str) -> Vec<(usize, f64)> {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Vec::new();
    }

    let mut freq: BTreeMap<usize, f64> = BTreeMap::new();
    for word in jieba().cut(cleaned, false) {
        let w = word.trim();
        if w.is_empty() {
            continue;
        }
        let idx = token_hash(w);
        *freq.entry(idx).or_insert(0.0) += 1.0;
    }

    let mut ch_buf = [0u8; 4];
    for ch in cleaned.chars() {
        if !ch.is_whitespace() {
            let s = ch.encode_utf8(&mut ch_buf);
            let idx = token_hash(s);
            *freq.entry(idx).or_insert(0.0) += 0.5;
        }
    }

    if freq.is_empty() {
        return Vec::new();
    }

    let norm = freq.values().map(|v| v * v).sum::<f64>().sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return Vec::new();
    }

    freq.into_iter().map(|(k, v)| (k, v / norm)).collect()
}

/// Cosine similarity between two sorted sparse L2-normalized vectors.
pub fn cosine_similarity_sparse(a: &[(usize, f64)], b: &[(usize, f64)]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (mut i, mut j) = (0usize, 0usize);
    let mut dot = 0.0f64;
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                dot += a[i].1 * b[j].1;
                i += 1;
                j += 1;
            }
        }
    }
    dot
}

/// Hybrid retrieval ranking score matching `meapet/memory/db.py::_hybrid_score`.
pub fn hybrid_score(sim: f64, importance: i64, days_since_recall: f64, decay_factor: f64) -> f64 {
    let recency = (1.0 - days_since_recall * 0.02).max(0.3);
    sim * (importance as f64 / 5.0) * decay_factor * recency + (importance as f64) * 0.01
}

/// Contradiction guard matching legacy `MeaMemory._has_contradiction`.
pub fn has_contradiction(text_a: &str, text_b: &str) -> bool {
    const NEGATION_BASES: &[&str] = &["喜欢", "讨厌", "想要", "想", "会", "能", "可以", "愿意"];

    let a_lower = text_a.trim().to_lowercase();
    let b_lower = text_b.trim().to_lowercase();
    let toks_a: Vec<&str> = jieba().cut(&a_lower, false);
    let toks_b: Vec<&str> = jieba().cut(&b_lower, false);

    let has_not_a = toks_a.contains(&"不");
    let has_not_b = toks_b.contains(&"不");

    for &base in NEGATION_BASES {
        let a_has = toks_a.contains(&base);
        let b_has = toks_b.contains(&base);
        let a_pos = a_has && !has_not_a;
        let b_pos = b_has && !has_not_b;
        let a_neg = a_has && has_not_a;
        let b_neg = b_has && has_not_b;
        if (a_pos && b_neg) || (b_pos && a_neg) {
            return true;
        }
    }

    (toks_a.contains(&"喜欢") && toks_b.contains(&"讨厌"))
        || (toks_b.contains(&"喜欢") && toks_a.contains(&"讨厌"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_hash_and_cosine_deterministic() {
        let e1 = compute_embedding("主人喜欢抹茶拿铁和冰美式");
        let e2 = compute_embedding("抹茶拿铁好喝");
        let e3 = compute_embedding("今天下雨带伞");
        assert!(!e1.is_empty());
        assert!(cosine_similarity_sparse(&e1, &e2) > cosine_similarity_sparse(&e1, &e3));
    }

    #[test]
    fn contradiction_detection_works() {
        assert!(has_contradiction("主人喜欢吃香菜", "主人不喜欢吃香菜"));
        assert!(has_contradiction("主人喜欢喝咖啡", "主人讨厌喝咖啡"));
        assert!(!has_contradiction("主人喜欢喝咖啡", "主人喜欢喝抹茶"));
    }

    #[test]
    fn fts_tokenizer_and_query_builder_escape_safely() {
        let toks = tokenize_for_fts("主人养的橘猫叫咪咪，喜欢抹茶拿铁！");
        assert!(toks.contains("橘猫") || toks.contains("咪咪"));
        assert!(toks.contains("抹茶"));

        let q = build_fts5_match_query("咪咪最近怎么样？NOT * \"evil\":-1").unwrap();
        assert!(q.contains("\"咪咪\""));
        assert!(!q.contains("NOT "));
    }

    #[test]
    fn dense_f32_roundtrip_and_cosine() {
        let a = vec![1.0f32, 0.0, 2.0, -0.5];
        let b = vec![1.0f32, 0.0, 2.0, -0.5];
        let c = vec![0.0f32, 1.0, 0.0, 0.0];
        let bytes = encode_dense_f32(&a);
        assert_eq!(decode_dense_f32(&bytes), a);
        assert!((cosine_similarity_dense(&a, &b) - 1.0).abs() < 1e-6);
        assert!(cosine_similarity_dense(&a, &c).abs() < 1e-6);
    }
}

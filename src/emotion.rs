//! Emotion rates per speech with the ed8 dictionary (Widmann & Wich 2023; config/ed8.yml, CC0).
//!
//! Application follows the authors' replication code: tokens lowercased, exact whole-token
//! matching (the dictionary lists inflected forms, so no stemming), negation control by
//! compounding a negator ("nicht", "nichts", "kein", "keine", "keinen") with the next token —
//! a negated term therefore does not count — and rates relative to *all* tokens.
//! Deviation: parliamentary courtesy formulas ("Liebe Kolleginnen", "Vielen Dank") are not
//! emotion and are removed from the dictionary (config/ed8_exclude.txt).
//! Stored per speech in `metrics_emotion` as rates per 1,000 tokens.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Instant;

use anyhow::Result;
use rayon::prelude::*;
use rusqlite::{Connection, params};

use crate::text;

/// Bump when the dictionary or matching changes; stale rows are recomputed.
pub const EMOTION_VERSION: i64 = 3; // 2: courtesy formulas excluded; 3: spelling/OCR normalisation

/// Emotion keys in dictionary order (bit i of the mask = EMOTIONS[i]).
pub const EMOTIONS: [&str; 8] =
    ["anger", "fear", "disgust", "sadness", "joy", "enthusiasm", "pride", "hope"];
const NEGATIVE_MASK: u8 = 0b0000_1111;
const POSITIVE_MASK: u8 = 0b1111_0000;
const NEGATORS: &[&str] = &["nicht", "nichts", "kein", "keine", "keinen"];

/// word form → bitmask of emotions.
/// Courtesy terms (salutations, thanks) removed from the dictionary are excluded from matching.
static DICT: LazyLock<HashMap<String, u8>> = LazyLock::new(|| {
    let mut d = parse_ed8(include_str!("../config/ed8.yml"));
    for w in include_str!("../config/ed8_exclude.txt")
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
    {
        d.remove(w);
    }
    d
});

/// Parse the ed8 YAML: `'EMOTION': [ a , b , … ]` flow lists, possibly spanning many lines.
fn parse_ed8(src: &str) -> HashMap<String, u8> {
    let mut out: HashMap<String, u8> = HashMap::new();
    for (i, emo) in EMOTIONS.iter().enumerate() {
        let key = format!("'{}':", emo.to_uppercase());
        let start = src.find(&key).unwrap_or_else(|| panic!("ed8.yml: missing {key}"));
        let open = start + src[start..].find('[').expect("ed8.yml: missing [");
        let close = open + src[open..].find(']').expect("ed8.yml: missing ]");
        for term in src[open + 1..close].split(',') {
            let t = term.trim();
            if !t.is_empty() {
                *out.entry(t.to_lowercase()).or_default() |= 1 << i;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Emotion {
    pub n_tokens: usize,
    /// Rate per 1,000 tokens for each of `EMOTIONS`.
    pub rates: [f64; 8],
    pub negative: f64,
    pub positive: f64,
}

/// ed8 rates for one text. A term counts once per emotion it belongs to; the aggregates count a
/// token once if it carries any negative (resp. positive) emotion.
pub fn emotion(text_: &str) -> Emotion {
    let ws: Vec<String> = text::normalized_words(text_).iter().map(|w| w.to_lowercase()).collect();
    let n = ws.len();
    let mut counts = [0usize; 8];
    let (mut neg, mut pos) = (0usize, 0usize);
    let mut i = 0;
    while i < ws.len() {
        if NEGATORS.contains(&ws[i].as_str()) {
            i += 2; // negator + following token form one compound, which matches nothing
            continue;
        }
        if let Some(&mask) = DICT.get(&ws[i]) {
            for (b, c) in counts.iter_mut().enumerate() {
                if mask & (1 << b) != 0 {
                    *c += 1;
                }
            }
            neg += usize::from(mask & NEGATIVE_MASK != 0);
            pos += usize::from(mask & POSITIVE_MASK != 0);
        }
        i += 1;
    }
    let per_k = |c: usize| if n == 0 { 0.0 } else { 1000.0 * c as f64 / n as f64 };
    Emotion {
        n_tokens: n,
        rates: counts.map(per_k),
        negative: per_k(neg),
        positive: per_k(pos),
    }
}

const BATCH: usize = 5_000;

/// Compute emotion rates for all speeches without a current row. Resumable per batch.
pub fn compute(conn: &mut Connection) -> Result<usize> {
    let todo: i64 = conn.query_row(
        "SELECT COUNT(*) FROM speech s LEFT JOIN metrics_emotion e ON e.speech_id = s.id
         WHERE e.speech_id IS NULL OR e.version <> ?1",
        [EMOTION_VERSION],
        |r| r.get(0),
    )?;
    if todo == 0 {
        return Ok(0);
    }
    eprintln!("computing ed8 emotions for {todo} speeches…");
    let start = Instant::now();
    let mut done = 0;
    loop {
        let batch: Vec<(String, String)> = conn
            .prepare_cached(
                "SELECT s.id, s.text FROM speech s LEFT JOIN metrics_emotion e ON e.speech_id = s.id
                 WHERE e.speech_id IS NULL OR e.version <> ?1 LIMIT ?2",
            )?
            .query_map(params![EMOTION_VERSION, BATCH as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if batch.is_empty() {
            break;
        }
        let res: Vec<(String, Emotion)> =
            batch.into_par_iter().map(|(id, t)| { let e = emotion(&t); (id, e) }).collect();
        let tx = conn.transaction()?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT OR REPLACE INTO metrics_emotion (speech_id, version, n_tokens, anger, fear,
                    disgust, sadness, joy, enthusiasm, pride, hope, emo_negative, emo_positive)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;
            for (id, e) in &res {
                let r = &e.rates;
                ins.execute(params![
                    id, EMOTION_VERSION, e.n_tokens as i64, r[0], r[1], r[2], r[3], r[4], r[5],
                    r[6], r[7], e.negative, e.positive
                ])?;
            }
        }
        tx.commit()?;
        done += res.len();
    }
    eprintln!("emotions done: {done} speeches in {:.1}s", start.elapsed().as_secs_f64());
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_loads_all_emotions() {
        let mut per = [0usize; 8];
        for m in parse_ed8(include_str!("../config/ed8.yml")).values() {
            for (b, p) in per.iter_mut().enumerate() {
                if m & (1 << b) != 0 {
                    *p += 1;
                }
            }
        }
        // Unique entries per emotion (Dataverse file, version 1).
        assert_eq!(per, [4743, 4022, 4216, 3885, 2799, 2246, 3063, 2526]);
    }

    #[test]
    fn negation_blocks_match() {
        let e = emotion("Das ist eine Blamage.");
        assert!(e.rates[0] > 0.0, "blamage = anger");
        let e = emotion("Das ist keine Blamage.");
        assert_eq!(e.rates[0], 0.0);
        assert_eq!(e.n_tokens, 4);
    }

    #[test]
    fn courtesy_excluded() {
        assert_eq!(emotion("Liebe Kolleginnen und Kollegen, vielen Dank!").positive, 0.0);
    }

    #[test]
    fn aggregates_count_tokens_once() {
        // "angeklagt" is in anger, fear and sadness → one negative token.
        let e = emotion("angeklagt");
        assert_eq!(e.negative, 1000.0);
        assert_eq!(e.positive, 0.0);
    }
}

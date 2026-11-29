//! Lexical diversity (TTR, MTLD, HD-D) and readability metrics. Pure functions.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use crate::text::{self, Stemmer};

/// Type-token ratio; `None` for empty input.
pub fn ttr(tokens: &[String]) -> Option<f64> {
    if tokens.is_empty() {
        return None;
    }
    let types: HashSet<&str> = tokens.iter().map(String::as_str).collect();
    Some(types.len() as f64 / tokens.len() as f64)
}

const MTLD_THRESHOLD: f64 = 0.72;

/// Factor count for one pass (McCarthy & Jarvis 2010), with partial final factor.
fn mtld_factors<'a>(tokens: impl Iterator<Item = &'a str>, set: &mut HashSet<&'a str>) -> f64 {
    set.clear();
    let (mut factors, mut count) = (0.0, 0usize);
    for t in tokens {
        set.insert(t);
        count += 1;
        if set.len() as f64 / count as f64 <= MTLD_THRESHOLD {
            factors += 1.0;
            set.clear();
            count = 0;
        }
    }
    if count > 0 {
        let ttr = set.len() as f64 / count as f64;
        factors += (1.0 - ttr) / (1.0 - MTLD_THRESHOLD);
    }
    factors
}

/// MTLD with threshold 0.72, averaged over forward and backward passes.
///
/// `None` below 50 tokens, or when no factor accumulates (e.g. all tokens distinct,
/// where MTLD is unbounded).
pub fn mtld(tokens: &[String]) -> Option<f64> {
    if tokens.len() < 50 {
        return None;
    }
    let mut set = HashSet::new();
    let fwd = mtld_factors(tokens.iter().map(String::as_str), &mut set);
    let bwd = mtld_factors(tokens.iter().rev().map(String::as_str), &mut set);
    let n = tokens.len() as f64;
    let vals: Vec<f64> = [fwd, bwd]
        .into_iter()
        .filter(|&f| f > 0.0)
        .map(|f| n / f)
        .collect();
    if vals.is_empty() {
        None
    } else {
        Some(vals.iter().sum::<f64>() / vals.len() as f64)
    }
}

const HDD_SAMPLE: usize = 42;

/// HD-D (Malvern & Richards) with sample size 42; `None` below 42 tokens.
pub fn hdd(tokens: &[String]) -> Option<f64> {
    let n_tok = tokens.len();
    if n_tok < HDD_SAMPLE {
        return None;
    }
    let mut freq: HashMap<&str, usize> = HashMap::new();
    for t in tokens {
        *freq.entry(t).or_default() += 1;
    }
    // Group types by frequency to avoid repeating the product loop.
    let mut by_freq: HashMap<usize, usize> = HashMap::new();
    for &k in freq.values() {
        *by_freq.entry(k).or_default() += 1;
    }
    let sum: f64 = by_freq
        .into_iter()
        .map(|(k, types)| {
            let absent = if n_tok - k < HDD_SAMPLE {
                0.0
            } else {
                (0..HDD_SAMPLE).fold(1.0, |p, i| p * (n_tok - k - i) as f64 / (n_tok - i) as f64)
            };
            types as f64 * (1.0 - absent)
        })
        .sum();
    Some(sum / HDD_SAMPLE as f64)
}

#[derive(Debug, Clone)]
pub struct Readability {
    pub sentences: usize,
    pub words: usize,
    pub syllables: usize,
    pub avg_sentence_len: f64,
    /// Characters per word.
    pub avg_word_len: f64,
    pub avg_syllables_per_word: f64,
    /// Percent of words with more than 6 letters.
    pub pct_long_words: f64,
    /// Percent of words with at least 3 syllables.
    pub pct_polysyllabic: f64,
    pub pct_monosyllabic: f64,
    pub flesch_amstad: f64,
    /// Erste Wiener Sachtextformel.
    pub wstf1: f64,
}

/// Readability scores; `None` if the text has no words or no sentences.
pub fn readability(text: &str) -> Option<Readability> {
    let words = text::words(text);
    let n_sent = text::sentences(text).len();
    if words.is_empty() || n_sent == 0 {
        return None;
    }
    let (mut syl, mut letters, mut long, mut poly, mut mono) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for w in &words {
        let s = text::syllables(w);
        let l = w.chars().count();
        syl += s;
        letters += l;
        long += (l > 6) as usize;
        poly += (s >= 3) as usize;
        mono += (s == 1) as usize;
    }
    let nw = words.len() as f64;
    let asl = nw / n_sent as f64;
    let asw = syl as f64 / nw;
    let pct = |x: usize| 100.0 * x as f64 / nw;
    let (pct_long, pct_poly, pct_mono) = (pct(long), pct(poly), pct(mono));
    Some(Readability {
        sentences: n_sent,
        words: words.len(),
        syllables: syl,
        avg_sentence_len: asl,
        avg_word_len: letters as f64 / nw,
        avg_syllables_per_word: asw,
        pct_long_words: pct_long,
        pct_polysyllabic: pct_poly,
        pct_monosyllabic: pct_mono,
        flesch_amstad: 180.0 - asl - 58.5 * asw,
        wstf1: 0.1935 * pct_poly + 0.1672 * asl + 0.1297 * pct_long - 0.0327 * pct_mono - 0.875,
    })
}

#[derive(Debug, Clone)]
pub struct SpeechMetrics {
    pub n_tokens: usize,
    /// Distinct stems.
    pub n_types: usize,
    pub ttr: Option<f64>,
    pub mtld: Option<f64>,
    pub hdd: Option<f64>,
    pub readability: Option<Readability>,
}

/// All metrics for one speech; lexical diversity on stems, readability on raw text.
pub fn speech_metrics(text: &str, stemmer: &Stemmer) -> SpeechMetrics {
    let tokens: Vec<String> = text::normalized_words(text).iter().map(|w| stemmer.stem(w)).collect();
    let n_types = tokens.iter().map(String::as_str).collect::<HashSet<_>>().len();
    SpeechMetrics {
        n_tokens: tokens.len(),
        n_types,
        ttr: ttr(&tokens),
        mtld: mtld(&tokens),
        hdd: hdd(&tokens),
        readability: readability(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }
    fn distinct(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("w{i}")).collect()
    }

    #[test]
    fn ttr_basic() {
        assert_eq!(ttr(&[]), None);
        assert_eq!(ttr(&toks(&["a", "b", "a", "b"])), Some(0.5));
    }

    #[test]
    fn mtld_cases() {
        assert_eq!(mtld(&distinct(49)), None);
        // All distinct: no factor ever completes, remaining ttr = 1 -> 0 factors -> None.
        assert_eq!(mtld(&distinct(100)), None);
        // Identical tokens: a factor closes every 2 tokens (ttr 0.5 <= 0.72) -> 50 factors.
        let same = vec!["a".to_string(); 100];
        assert!((mtld(&same).unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn mtld_hand_case() {
        // "a b" repeated 25 times (50 tokens): ttr 1, 1, 3/3?? -> a,b,a: 2/3=.667 closes at 3.
        // Forward: a b a | b a b | ... 16 full factors (48 tokens), remaining "a b":
        // ttr 1 -> partial 0. MTLD fwd = 50/16 = 3.125. Backward is symmetric (b a b ...).
        let t: Vec<String> = (0..50).map(|i| if i % 2 == 0 { "a" } else { "b" }.to_string()).collect();
        assert!((mtld(&t).unwrap() - 50.0 / 16.0).abs() < 1e-9);
    }

    #[test]
    fn hdd_cases() {
        assert_eq!(hdd(&distinct(41)), None);
        assert!((hdd(&distinct(50)).unwrap() - 1.0).abs() < 1e-9);
        let same = vec!["a".to_string(); 100];
        assert!((hdd(&same).unwrap() - 1.0 / 42.0).abs() < 1e-9);
    }

    #[test]
    fn hdd_hand_case() {
        // 42 tokens: 41 x "a", 1 x "b". Sample is the whole text -> both types present.
        let mut t = vec!["a".to_string(); 41];
        t.push("b".into());
        assert!((hdd(&t).unwrap() - 2.0 / 42.0).abs() < 1e-9);
    }

    #[test]
    fn readability_known_text() {
        // Words: Das Haus ist groß Wir gehen heim = 7; syllables 1,1,1,1,1,2,1 = 8; 2 sentences.
        let r = readability("Das Haus ist groß. Wir gehen heim.").unwrap();
        assert_eq!((r.sentences, r.words, r.syllables), (2, 7, 8));
        let (asl, asw) = (3.5, 8.0 / 7.0);
        assert!((r.avg_sentence_len - asl).abs() < 1e-9);
        assert!((r.avg_syllables_per_word - asw).abs() < 1e-9);
        // letters: 3+4+3+4+3+5+4 = 26
        assert!((r.avg_word_len - 26.0 / 7.0).abs() < 1e-9);
        assert_eq!(r.pct_long_words, 0.0);
        assert_eq!(r.pct_polysyllabic, 0.0);
        assert!((r.pct_monosyllabic - 600.0 / 7.0).abs() < 1e-9);
        assert!((r.flesch_amstad - (180.0 - asl - 58.5 * asw)).abs() < 1e-9);
        let wstf = 0.1672 * asl - 0.0327 * (600.0 / 7.0) - 0.875;
        assert!((r.wstf1 - wstf).abs() < 1e-9);
    }

    #[test]
    fn readability_empty() {
        assert!(readability("").is_none());
        assert!(readability("2024 .").is_none());
    }

    #[test]
    fn speech_metrics_smoke() {
        let st = Stemmer::new();
        let m = speech_metrics("", &st);
        assert_eq!((m.n_tokens, m.n_types), (0, 0));
        assert!(m.ttr.is_none() && m.readability.is_none());
        let m = speech_metrics("Das Haus. Die Häuser. Das Haus.", &st);
        assert_eq!(m.n_tokens, 6);
        assert_eq!(m.n_types, 3); // das, haus, die
        assert!(m.mtld.is_none() && m.hdd.is_none());
        assert!(m.readability.is_some());
    }
}

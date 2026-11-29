//! Pure text helpers: tokenization, German sentence splitting, syllables, stemming.
#![allow(dead_code)]

use rust_stemmers::{Algorithm, Stemmer as Snowball};
use unicode_segmentation::UnicodeSegmentation;

/// Word tokens (original case) that contain at least one alphabetic char.
///
/// Pure numbers are dropped. `unicode_words` splits hyphenated compounds
/// ("CDU-Fraktion" -> "CDU", "Fraktion"); that is accepted.
pub fn words(text: &str) -> Vec<&str> {
    text.unicode_words()
        .filter(|w| w.chars().any(char::is_alphabetic))
        .collect()
}

const ABBREVIATIONS: &[&str] = &[
    "dr", "prof", "nr", "bzw", "ca", "vgl", "usw", "etc", "abs", "art", "mio", "mrd", "std", "st",
    "hr", "fr", "ggf", "inkl", "evtl", "sog", "jh",
];
const CLOSERS: &[char] = &['“', '”', '"', '»', '‘', '’', ')'];
const OPENERS: &[char] = &['„', '“', '"', '»', '«', '‚', '‘', '('];

/// Whether the period at byte offset `dot` ends an abbreviation, initial or ordinal.
fn is_abbreviation(text: &str, dot: usize) -> bool {
    let rev: String = text[..dot]
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric())
        .collect();
    let n = rev.chars().count();
    if n == 0 {
        return false;
    }
    // Single letters cover initials, "z. B.", "d. h.", "u. a.", "i. d. R.", "S.", "v.".
    if n == 1 || rev.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let tok: String = rev.chars().rev().collect::<String>().to_lowercase();
    ABBREVIATIONS.contains(&tok.as_str())
}

/// Split German text into sentences (trimmed, non-empty).
///
/// Splits after `.`, `!`, `?` (plus closing quotes) followed by whitespace and an
/// uppercase letter, digit or opening quote, except after abbreviations, single-letter
/// tokens and ordinals ("3. Oktober").
pub fn sentences(text: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < n {
        let (pos, c) = chars[i];
        if !matches!(c, '.' | '!' | '?') {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < n && CLOSERS.contains(&chars[j].1) {
            j += 1;
        }
        if j < n && chars[j].1.is_whitespace() {
            let end = chars[j].0;
            let mut k = j;
            while k < n && chars[k].1.is_whitespace() {
                k += 1;
            }
            if k < n {
                let nc = chars[k].1;
                let starts = nc.is_uppercase() || nc.is_ascii_digit() || OPENERS.contains(&nc);
                if starts && !(c == '.' && j == i + 1 && is_abbreviation(text, pos)) {
                    out.push(&text[start..end]);
                    start = chars[k].0;
                }
            }
        }
        i = j;
    }
    out.push(&text[start..]);
    out.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Heuristic German syllable count: number of maximal vowel runs
/// (a e i o u ä ö ü y), minimum 1 if the word has a letter, else 0.
///
/// Limitation: hiatus is undercounted ("Abgeordnete" -> 4, real 5).
pub fn syllables(word: &str) -> usize {
    let mut count = 0;
    let mut in_vowel = false;
    let mut has_letter = false;
    for c in word.chars().flat_map(char::to_lowercase) {
        has_letter |= c.is_alphabetic();
        let v = matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'ä' | 'ö' | 'ü' | 'y');
        if v && !in_vowel {
            count += 1;
        }
        in_vowel = v;
    }
    if has_letter { count.max(1) } else { 0 }
}

/// German Snowball stemmer.
pub struct Stemmer(Snowball);

impl Default for Stemmer {
    fn default() -> Self {
        Self::new()
    }
}

impl Stemmer {
    pub fn new() -> Self {
        Stemmer(Snowball::create(Algorithm::German))
    }

    /// Lowercases, then stems.
    pub fn stem(&self, word: &str) -> String {
        self.0.stem(&word.to_lowercase()).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_basic() {
        assert_eq!(
            words("Im Jahr 2024 sprach die Größe: 316 Stimmen, Bündnis!"),
            ["Im", "Jahr", "sprach", "die", "Größe", "Stimmen", "Bündnis"]
        );
        assert!(words("").is_empty());
        assert!(words("12 34 .").is_empty());
    }

    #[test]
    fn sentences_mixed() {
        let t = "Das ist z. B. gut. Dr. Müller kommt am 3. Oktober. Wirklich? Ja!";
        assert_eq!(
            sentences(t),
            ["Das ist z. B. gut.", "Dr. Müller kommt am 3. Oktober.", "Wirklich?", "Ja!"]
        );
    }

    #[test]
    fn sentences_abbreviations_and_initials() {
        assert_eq!(
            sentences("Frau A. Merkel sprach. Dann ging sie."),
            ["Frau A. Merkel sprach.", "Dann ging sie."]
        );
        // "usw." suppresses the split by design.
        assert_eq!(
            sentences("Das gilt u. a. für Art. 5 Abs. 2 usw. Weiter."),
            ["Das gilt u. a. für Art. 5 Abs. 2 usw. Weiter."]
        );
        assert_eq!(
            sentences("Er sagte „Nein.“ „Doch!“ rief sie."),
            ["Er sagte „Nein.“", "„Doch!“ rief sie."]
        );
        assert_eq!(
            sentences("Es war im 5. Jh. v. Chr. Danach."),
            ["Es war im 5. Jh. v. Chr.", "Danach."]
        );
        assert_eq!(sentences("kein Satzende"), ["kein Satzende"]);
        assert!(sentences("   ").is_empty());
    }

    #[test]
    fn syllable_counts() {
        assert_eq!(syllables("Haus"), 1);
        assert_eq!(syllables("Bundestag"), 3);
        assert_eq!(syllables("Präsident"), 3);
        assert_eq!(syllables("Regierung"), 3);
        assert_eq!(syllables("Abgeordnete"), 4); // known undercount (real: 5)
        assert_eq!(syllables("Strpf"), 1);
        assert_eq!(syllables(""), 0);
        assert_eq!(syllables("2024"), 0);
    }

    #[test]
    fn stemmer_behaviour() {
        let s = Stemmer::new();
        assert_eq!(s.stem("HAUS"), s.stem("haus"));
        assert_eq!(s.stem("Haus"), s.stem("Haus"));
        assert_eq!(s.stem("Häuser"), "haus");
        assert_eq!(s.stem("Hauses"), "haus");
    }
}

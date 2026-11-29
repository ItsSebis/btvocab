//! Pure text helpers: tokenization, German sentence splitting, syllables, stemming.
#![allow(dead_code)]

use rust_stemmers::{Algorithm, Stemmer as Snowball};
use unicode_segmentation::UnicodeSegmentation;

/// Word tokens (original case) that contain at least one alphabetic char.
///
/// Pure numbers are dropped. `unicode_words` splits hyphenated compounds
/// ("CDU-Fraktion" -> "CDU", "Fraktion"); that is accepted.
/// Gendered forms are kept as one token: the protocols render spoken gendering as
/// "Bürger/-innen" (also "*innen", ":innen", "_innen", "/innen", "/in").
pub fn words(text: &str) -> Vec<&str> {
    const GENDER_SEPS: &[&str] = &["/-", "*", ":", "_", "/"];
    let mut out: Vec<(usize, &str)> = Vec::new();
    for (i, w) in text.unicode_word_indices() {
        if matches!(w, "innen" | "in" | "Innen")
            && let Some(&(pi, pw)) = out.last()
        {
            let gap = &text[pi + pw.len()..i];
            if GENDER_SEPS.contains(&gap) {
                let end = i + w.len();
                *out.last_mut().unwrap() = (pi, &text[pi..end]);
                continue;
            }
        }
        if w.chars().any(char::is_alphabetic) {
            out.push((i, w));
        }
    }
    out.into_iter().map(|(_, w)| w).collect()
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

/// Heuristic German syllable count (vowel nuclei with diphthong handling, see body),
/// minimum 1 if the word has a letter, else 0.
/// Limitation: "ie" is always one nucleus ("Familie" -> 3, real 4).
pub fn syllables(word: &str) -> usize {
    // Within a vowel run, diphthongs/long-vowel digraphs count as one nucleus
    // (matched greedily left to right); any other vowel starts a new syllable, so hiatus
    // like "Steu-er", "Bau-er", "Abge-ord-nete", "The-a-ter" is counted correctly.
    // "u" after "q" is a consonant ("Quote").
    const DIGRAPHS: &[[char; 2]] = &[
        ['a', 'i'], ['a', 'u'], ['ä', 'u'], ['e', 'i'], ['e', 'u'], ['i', 'e'],
        ['a', 'a'], ['e', 'e'], ['o', 'o'], ['a', 'y'], ['e', 'y'],
    ];
    let is_vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'ä' | 'ö' | 'ü' | 'y');
    let chars: Vec<char> = word.chars().flat_map(char::to_lowercase).collect();
    if !chars.iter().any(|c| c.is_alphabetic()) {
        return 0;
    }
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if !is_vowel(c) || (c == 'u' && i > 0 && chars[i - 1] == 'q') {
            i += 1;
            continue;
        }
        count += 1;
        let digraph = chars
            .get(i + 1)
            .is_some_and(|&n| DIGRAPHS.contains(&[c, n]));
        i += if digraph { 2 } else { 1 };
    }
    count.max(1)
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

// ---------------------------------------------------------------------------------------------
// Orthography / OCR normalization for cross-era comparability (WP 1–13 text archives)

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

fn tab_pairs(src: &'static str) -> HashMap<&'static str, &'static str> {
    src.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once('\t'))
        .map(|(a, b)| (a.trim(), b.trim()))
        .collect()
}

/// 1996 reform ß→ss pairs (lowercase), derived from the corpus: `config/orthography_ss.txt`.
static REFORM_SS: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| tab_pairs(include_str!("../config/orthography_ss.txt")));
/// Longest-first entries (≥ 5 chars) for suffix matches on unseen compounds
/// ("abrüstungsausschuß" → "…ausschuss").
static REFORM_SS_SUFFIXES: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    let mut v: Vec<_> = REFORM_SS.iter().filter(|(k, _)| k.chars().count() >= 5).map(|(k, v)| (*k, *v)).collect();
    v.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    v
});
/// Word-initial umlaut lost in OCR ("Offentlichkeit"), case-sensitive: `config/ocr_umlaut.txt`.
static OCR_UMLAUT: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| tab_pairs(include_str!("../config/ocr_umlaut.txt")));
/// "I" read as "l" at the start of frequent words ("lch", "ln").
const OCR_L_FOR_I: &[(&str, &str)] = &[
    ("lch", "Ich"), ("ln", "In"), ("lm", "Im"), ("lhr", "Ihr"), ("lhre", "Ihre"), ("lhren", "Ihren"),
    ("lhrer", "Ihrer"), ("lhnen", "Ihnen"), ("lhm", "Ihm"), ("lhn", "Ihn"), ("lst", "Ist"),
];

/// Text-level OCR repairs before tokenization: letter-spaced emphasis ("d i e" → "die",
/// WP 1–8 typesetting) and the split "j a" → "ja" (WP 10 scans). Unchanged text is borrowed.
pub fn normalize_text(text: &str) -> Cow<'_, str> {
    let toks: Vec<&str> = text.split(' ').collect();
    let single = |t: &str| t.chars().count() == 1 && t.chars().all(char::is_alphabetic);
    if !toks.windows(2).any(|w| single(w[0]) && single(w[1])) {
        return Cow::Borrowed(text);
    }
    let mut out: Vec<String> = Vec::with_capacity(toks.len());
    let mut i = 0;
    while i < toks.len() {
        let mut j = i;
        while j < toks.len() && single(toks[j]) {
            j += 1;
        }
        let run = j - i;
        let ja = run == 2 && toks[i] == "j" && toks[i + 1] == "a";
        if run >= 3 || ja {
            out.push(toks[i..j].concat());
            i = j;
        } else {
            out.push(toks[i].to_string());
            i += 1;
        }
    }
    Cow::Owned(out.join(" "))
}

fn with_case_of(orig: &str, lower_repl: &str) -> String {
    match orig.chars().next() {
        Some(c) if c.is_uppercase() => {
            let mut cs = lower_repl.chars();
            cs.next().map(|f| f.to_uppercase().chain(cs).collect()).unwrap_or_default()
        }
        _ => lower_repl.to_string(),
    }
}

/// Token-level normalization: OCR umlaut loss and l/I confusions (list-based), then the
/// 1996 ß→ss reform spelling ("daß" → "dass", "Ausschuß" → "Ausschuss", also as the last part
/// of unseen compounds). Case of the first letter is kept. A no-op on post-2006 text except for
/// the rare old-spelling forms that survived there.
pub fn normalize_word(w: &str) -> Cow<'_, str> {
    if let Some(r) = OCR_UMLAUT.get(w) {
        return Cow::Borrowed(r);
    }
    if let Some((_, r)) = OCR_L_FOR_I.iter().find(|(k, _)| *k == w) {
        return Cow::Borrowed(r);
    }
    if !w.contains('ß') {
        return Cow::Borrowed(w);
    }
    let lower = w.to_lowercase();
    if let Some(r) = REFORM_SS.get(lower.as_str()) {
        return Cow::Owned(with_case_of(w, r));
    }
    for (k, r) in REFORM_SS_SUFFIXES.iter() {
        if let Some(stem) = lower.strip_suffix(k) {
            return Cow::Owned(with_case_of(w, &format!("{stem}{r}")));
        }
    }
    Cow::Borrowed(w)
}

/// [`words`] after [`normalize_text`], each token passed through [`normalize_word`].
pub fn normalized_words(text: &str) -> Vec<String> {
    let t = normalize_text(text);
    words(&t).into_iter().map(|w| normalize_word(w).into_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization() {
        assert_eq!(normalize_word("daß"), "dass");
        assert_eq!(normalize_word("Daß"), "Dass");
        assert_eq!(normalize_word("Ausschuß"), "Ausschuss");
        assert_eq!(normalize_word("Verkehrsausschußvorsitzender"), "Verkehrsausschussvorsitzender");
        assert_eq!(normalize_word("Großmut"), "Großmut");
        assert_eq!(normalize_word("Abrüstungsunterausschuß"), "Abrüstungsunterausschuss");
        assert_eq!(normalize_word("Straße"), "Straße");
        assert_eq!(normalize_word("Buße"), "Buße");
        assert_eq!(normalize_word("Offentlichkeit"), "Öffentlichkeit");
        assert_eq!(normalize_word("lch"), "Ich");
        assert_eq!(normalize_word("dass"), "dass");
        assert!(matches!(normalize_word("Haus"), Cow::Borrowed(_)));
        assert_eq!(normalize_text("das ist j a so"), "das ist ja so");
        assert_eq!(normalize_text("Das ist d i e Frage"), "Das ist die Frage");
        assert_eq!(normalize_text("Punkt a und b"), "Punkt a und b");
        assert!(matches!(normalize_text("nichts zu tun"), Cow::Borrowed(_)));
        assert_eq!(normalized_words("Ich weiß, daß d i e Offentlichkeit"), ["Ich", "weiß", "dass", "die", "Öffentlichkeit"]);
    }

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
    fn gendered_forms_stay_one_token() {
        assert_eq!(
            words("Liebe Bürger/-innen, Kolleg*innen und Migrant:innen sowie Künstler/in!"),
            vec!["Liebe", "Bürger/-innen", "Kolleg*innen", "und", "Migrant:innen", "sowie", "Künstler/in"]
        );
        // Not glued when separated by space or other words.
        assert_eq!(words("von innen heraus"), vec!["von", "innen", "heraus"]);
        assert_eq!(words("2024/in"), vec!["in"]);
    }

    #[test]
    fn syllable_counts() {
        assert_eq!(syllables("Haus"), 1);
        assert_eq!(syllables("Bundestag"), 3);
        assert_eq!(syllables("Präsident"), 3);
        assert_eq!(syllables("Regierung"), 3);
        assert_eq!(syllables("Abgeordnete"), 5);
        assert_eq!(syllables("Steuer"), 2);
        assert_eq!(syllables("Bauern"), 2);
        assert_eq!(syllables("Theater"), 3);
        assert_eq!(syllables("Koalition"), 5);
        assert_eq!(syllables("Quote"), 2);
        assert_eq!(syllables("Europa"), 3);
        assert_eq!(syllables("Bürgerinnen"), 4);
        assert_eq!(syllables("Familie"), 3); // known undercount (real: Fa-mi-li-e = 4)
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

//! Segmenter for the plain-text plenary protocols of WP 1–17 (`ppNN.zip` archives).
//!
//! Each archive entry is `<DOKUMENT><WAHLPERIODE/><NR/><DATUM/><TEXT>…</TEXT></DOKUMENT>` with
//! the whole session as one plain-text block. This module turns that text into the same
//! [`Protocol`]/[`Speech`]/[`Segment`] structures as `xmlparse`, so everything downstream is
//! source-agnostic. Milestone 1 covers the hard-wrapped layout of WP 14–18 (WP 18 also exists
//! as XML and serves as ground truth, see `validate`). Pipeline (docs/historical.md):
//!
//! 1. normalize (CRLF, NBSP, soft hyphens, tabs, trailing bookmark list)
//! 2. split sessions at `Beginn: … Uhr` / `(Schluss: … Uhr)`
//! 3. cut: debate between them; annex after Schluss → "zu Protokoll" speeches (`in_anlage`)
//! 4. strip page noise: running headers, `(A)`–`(D)` column markers, footnote lines; page-top
//!    speaker captions are dropped during segmentation (they need the current speaker)
//! 5. join wrapped lines into paragraphs with careful de-hyphenation
//! 6. interjections: paren-depth tracking from a line-initial `(` → comments
//! 7. turn detection on paragraph starts: MP / chair / government / Bundesrat / Fortsetzung
//! 8. speech assembly with Main / Chair / Other segments (XML semantics)
//! 9. agenda item (TOP) id/title from chair formulas


use std::collections::BTreeMap;

use anyhow::{Result, bail};

use crate::xmlparse::{Protocol, Segment, SegmentSpeaker, Speaker, Speech};

// ---------------------------------------------------------------------------------------------
// Archive entry wrapper

#[derive(Debug, Clone)]
pub struct ArchiveDoc {
    pub wahlperiode: u16,
    /// e.g. "18/50".
    pub nr: String,
    /// as given, `dd.mm.yyyy`.
    pub date: String,
    pub text: String,
}

fn tag_content<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let s = xml.find(&open)? + open.len();
    let e = xml[s..].find(&close).map(|e| s + e).unwrap_or(xml.len());
    Some(&xml[s..e])
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| {
            let ent = &tail[1..e];
            let ch = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => ent
                    .strip_prefix("#x")
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                    .and_then(char::from_u32),
            };
            ch.map(|c| (c, e + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push(c);
                rest = &tail[len..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Read one archive entry (`<DOKUMENT>…`). `None` if it has no `<TEXT>` (e.g. the DTD file).
pub fn read_archive_doc(xml: &str) -> Option<ArchiveDoc> {
    let text = tag_content(xml, "TEXT")?;
    let text = text
        .trim_start()
        .strip_prefix("<![CDATA[")
        .map(|t| t.trim_end().trim_end_matches("]]>").to_string())
        .unwrap_or_else(|| decode_entities(text));
    Some(ArchiveDoc {
        wahlperiode: tag_content(xml, "WAHLPERIODE").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
        nr: tag_content(xml, "NR").map(|s| s.trim().to_string()).unwrap_or_default(),
        date: tag_content(xml, "DATUM").map(|s| s.trim().to_string()).unwrap_or_default(),
        text,
    })
}

/// `dd.mm.yyyy` → `yyyy-mm-dd` (unchanged if not in that form).
pub fn iso_date(d: &str) -> String {
    let parts: Vec<&str> = d.trim().split('.').collect();
    if let [dd, mm, yyyy] = parts[..] {
        if let (Ok(d), Ok(m), Ok(y)) = (dd.parse::<u32>(), mm.parse::<u32>(), yyyy.parse::<u32>()) {
            return format!("{y:04}-{m:02}-{d:02}");
        }
    }
    d.trim().to_string()
}

// ---------------------------------------------------------------------------------------------
// Statistics

#[derive(Debug, Clone, Default)]
pub struct TextStats {
    /// Party labels in turn heads that the normalization table does not know.
    pub unknown_parties: BTreeMap<String, usize>,
    /// MPs listed in the table of contents per session: (session, [(surname, party)]).
    /// Recall proxy for WPs without XML (`validate-text`).
    pub toc: Vec<(u32, Vec<(String, String)>)>,
    pub missing_beginn: usize,
    pub missing_schluss: usize,
}

impl TextStats {
    pub fn merge(&mut self, o: &TextStats) {
        for (k, v) in &o.unknown_parties {
            *self.unknown_parties.entry(k.clone()).or_default() += v;
        }
        self.missing_beginn += o.missing_beginn;
        self.toc.extend(o.toc.iter().cloned());
        self.missing_schluss += o.missing_schluss;
    }
}

/// Bump when the segmentation output changes; `parse --archive` re-parses archives parsed with
/// an older version.
pub const SEGMENTER_VERSION: u32 = 4;

// ---------------------------------------------------------------------------------------------
// Era-dependent layout


/// Page layout of the archive text (docs/historical.md, survey).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// WP 1–13: one paragraph per line; page captions next to running headers (WP 13: also
    /// after blank lines mid-speech).
    Unwrapped,
    /// WP 14–18: hard-wrapped columns with end-of-line hyphenation and column markers.
    Wrapped,
}

pub fn layout_for(wp: u16) -> Layout {
    if wp <= 13 { Layout::Unwrapped } else { Layout::Wrapped }
}

// ---------------------------------------------------------------------------------------------
// Step 1: normalize

/// Marks the position of a removed page header (page break) in the line stream.
const PAGE_BREAK: &str = "\u{1}";

fn normalize_lines(raw: &str) -> Vec<String> {
    let mut lines: Vec<&str> = raw.split('\n').collect();
    // Trailing PDF bookmark list ("\t50. Sitzung", "\tInhaltsverzeichnis", …).
    while let Some(l) = lines.last() {
        let t = l.trim_end_matches('\r');
        if t.starts_with('\t') || t.trim().is_empty() {
            lines.pop();
        } else {
            break;
        }
    }
    lines
        .into_iter()
        .map(|l| {
            let mut s = String::with_capacity(l.len());
            for c in l.chars() {
                match c {
                    // bullets and boxes are OCR noise of the scans ("(Zuruf …) •")
                    '\r' | '\u{ad}' | '\u{1}' | '•' | '■' | '▪' => {}
                    '\t' | '\u{a0}' | '\u{2009}' | '\u{202f}' => s.push(' '),
                    _ => s.push(c),
                }
            }
            fix_punct_spacing(s.trim())
        })
        .flat_map(split_beginn)
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut acc: Vec<String>, l| {
            // "Die Sitzung wird um 10 Uhr 2 Minuten durch" / "den Präsidenten Dr. Köhler eröffnet."
            if let Some(prev) = acc.last_mut() {
                if sitzung_wird(prev) && !prev.contains("eröffnet") && l.contains("eröffnet") && l.len() < 120 {
                    prev.push(' ');
                    prev.push_str(&l);
                    return acc;
                }
            }
            acc.push(l);
            acc
        })
}

/// Start of the WP 1–2 opening formula "Die Sitzung wird um … eröffnet." (OCR: "I Die …",
/// "Die -Sitzung").
fn sitzung_wird(l: &str) -> bool {
    let t = l.trim_start_matches(['I', '|', ' ']);
    t.starts_with("Die") && t.find("Sitzung wird").is_some_and(|p| p < 8) && l.len() < 250
}

/// `(Beginn: 21.13 Uhr.)` → `Beginn: 21.13 Uhr`; `Beginn: 9.02 Uhr Vizepräsident Scheel: …` is
/// split into two lines (WP 1–13 OCR).
fn split_beginn(l: String) -> Vec<String> {
    // `Stenographischer BerichtBeginn: 16.02 Uhr` (4/176)
    if let Some(p) = l.find("Beginn:").filter(|&p| p > 0 && l[..p].trim_end().ends_with("Bericht")) {
        return vec![l[..p].trim_end().to_string(), l[p..].to_string()];
    }
    let inner = l.strip_prefix('(').and_then(|x| x.strip_suffix(')')).map(|x| x.trim_end_matches('.'));
    if let Some(b) = inner.filter(|b| b.starts_with("Beginn") && b.len() < 40) {
        return vec![b.to_string()];
    }
    if l.starts_with("Beginn") && l.len() >= 40 {
        if let Some(p) = l.find(" Uhr ") {
            if p < 30 {
                let rest = l[p + 5..].trim_start_matches(['.', ' ']).to_string();
                return vec![l[..p + 4].to_string(), rest];
            }
        }
    }
    vec![l]
}

/// Later WP 18 files set a space before punctuation (`eröffnet .`, `Dr . Thomas`, `13 .00 Uhr`).
fn fix_punct_spacing(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &c) in cs.iter().enumerate() {
        if c == ' '
            && i > 0
            && (cs[i - 1].is_alphanumeric() || matches!(cs[i - 1], ')' | '"' | '“'))
            && cs.get(i + 1).is_some_and(|n| matches!(n, '.' | ',' | ';' | ':' | '!' | '?'))
        {
            continue;
        }
        out.push(c);
    }
    out
}

/// Some PDF conversions emit the text layer twice, column block by column block (17/250).
/// When a large share of long paragraphs repeats a paragraph seen shortly before, drop the
/// repeats. Normal files are left untouched (identical statements by different MPs exist).
fn dedup_layers(lines: Vec<String>) -> Vec<String> {
    // paragraphs = runs of non-blank lines
    let mut paras: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if lines[i].is_empty() {
            i += 1;
            continue;
        }
        let s = i;
        while i < lines.len() && !lines[i].is_empty() {
            i += 1;
        }
        paras.push((s, i));
    }
    let long = |&(s, e): &(usize, usize)| e - s >= 2 && lines[s..e].iter().map(|l| l.len()).sum::<usize>() >= 100;
    let mut seen: std::collections::HashMap<&[String], usize> = std::collections::HashMap::new();
    let mut repeats = Vec::new();
    let mut n_long = 0;
    for (k, p) in paras.iter().enumerate() {
        if !long(p) || lines[p.0].starts_with('(') {
            continue;
        }
        n_long += 1;
        let key = &lines[p.0..p.1];
        if let Some(&prev) = seen.get(key) {
            if k - prev <= 60 {
                repeats.push(k);
            }
        }
        seen.insert(key, k);
    }
    if n_long == 0 || (repeats.len() as f64) < 0.2 * n_long as f64 {
        return lines;
    }
    let mut drop = vec![false; lines.len()];
    for k in repeats {
        let (s, e) = paras[k];
        drop[s..e].iter_mut().for_each(|d| *d = true);
    }
    lines.into_iter().zip(drop).filter(|(_, d)| !d).map(|(l, _)| l).collect()
}

// ---------------------------------------------------------------------------------------------
// Step 2/3: sessions, debate cut, annex

#[derive(Debug, Clone, PartialEq)]
struct SessionSpan {
    number: Option<u32>,
    /// First debate line (after `Beginn:`).
    start: usize,
    /// One past the last debate line (the Schluss line, or end).
    end: usize,
    /// Annex lines are `end + 1 .. annex_end`.
    annex_end: usize,
    has_schluss: bool,
}

fn is_beginn(l: &str) -> bool {
    // WP 1–2: "Die Sitzung wird um 14 Uhr 45 Minuten durch den Präsidenten Dr. Köhler eröffnet."
    // (not "… wieder eröffnet" after a break)
    if sitzung_wird(l) {
        return l.contains("eröffnet") && !l.contains("wieder") && !l.contains("erneut");
    }
    // "Begin:" is an OCR variant (5/24)
    let kw = if l.starts_with("Beginn") { "Beginn" } else { "Begin" };
    if !(l.len() < 40 && l.starts_with(kw)) {
        return false;
    }
    let r = l[kw.len()..].trim_start();
    let time = r.trim_start_matches(':').trim().trim_end_matches('.');
    // `Beginn: 9.01` without "Uhr" (4/69)
    let bare_time = !time.is_empty() && time.len() <= 5 && time.chars().all(|c| c.is_ascii_digit() || c == '.');
    (l.contains("Uhr") || bare_time) && (r.starts_with(':') || r.starts_with(|c: char| c.is_ascii_digit()))
}

fn is_schluss(l: &str) -> bool {
    let l = l.trim();
    l.len() < 60
        && (l.starts_with("(Schluss") || l.starts_with("(Schluß"))
        && l.ends_with(')')
        && l.contains("Uhr")
}

fn session_number_before(lines: &[String], beginn: usize) -> Option<u32> {
    let from = beginn.saturating_sub(40);
    for l in lines[from..beginn].iter().rev() {
        if let Some(n) = l.strip_suffix(". Sitzung") {
            if let Ok(n) = n.trim().parse() {
                return Some(n);
            }
        }
    }
    None
}

fn split_sessions(lines: &[String]) -> Vec<SessionSpan> {
    let mut beginns: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| is_beginn(l)).map(|(i, _)| i).collect();
    if beginns.is_empty() {
        // No opening formula (1/1, the constituent session): the debate starts at the first
        // chair turn head after the table of contents.
        if let Some(i) = (0..lines.len()).find(|&i| {
            !lines[i].contains(". . .") && matches!(detect_head(lines, i), Some((Head { kind: HeadKind::Chair(_), .. }, _, _)))
        }) {
            beginns.push(i.saturating_sub(1));
        }
    }
    // A repeated first page yields two `Beginn` lines close together: keep the later one.
    beginns.dedup_by(|later, earlier| {
        if *later - *earlier < 60 {
            *earlier = *later;
            true
        } else {
            false
        }
    });
    let mut out = Vec::new();
    for (k, &b) in beginns.iter().enumerate() {
        let limit = beginns.get(k + 1).copied().unwrap_or(lines.len());
        let schluss = (b + 1..limit).find(|&i| is_schluss(&lines[i]));
        let next_start = beginns.get(k + 1).map(|&nb| {
            // Next session's front matter starts at its "Plenarprotokoll" line, if any.
            (b + 1..nb).rev().take(400).find(|&i| lines[i].starts_with("Plenarprotokoll")).unwrap_or(nb)
        });
        let annex_end = next_start.unwrap_or(lines.len());
        let end = schluss.unwrap_or_else(|| {
            // No Schluss marker: the annex starts at "Anlagen zum Stenografischen Bericht"/"Anlage 1".
            (b + 1..annex_end)
                .find(|&i| {
                    lines[i].starts_with("Anlagen zum Stenogra") || lines[i] == "Anlage 1"
                })
                .unwrap_or(annex_end)
        });
        out.push(SessionSpan {
            number: session_number_before(lines, b),
            start: b + 1,
            end,
            annex_end: annex_end.max(end),
            has_schluss: schluss.is_some(),
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Step 4: page noise

/// `[1234 ]Deutscher Bundestag – 18. Wahlperiode – 50. Sitzung. Berlin, … [1234]`
fn is_running_header(l: &str) -> bool {
    let Some(p) = l.find("Deutscher Bundestag") else { return false };
    let pre = l[..p].trim();
    if !(pre.is_empty() || pre.chars().all(|c| c.is_ascii_digit() || "IVXLC".contains(c))) {
        return false;
    }
    let rest = &l[p + "Deutscher Bundestag".len()..];
    // Some files print the header twice on one line.
    rest.contains("Wahlperiode") && rest.contains("Sitzung") && rest.len() < 300
}

fn is_column_marker(l: &str) -> bool {
    let mut s = l.trim();
    if s.is_empty() {
        return false;
    }
    while !s.is_empty() {
        let b = s.as_bytes();
        if b.len() >= 3 && b[0] == b'(' && (b'A'..=b'D').contains(&b[1]) && b[2] == b')' {
            s = s[3..].trim_start();
        } else {
            return false;
        }
    }
    true
}

/// Footnote lines at a page bottom: `1) Anlage 9`, `2)  Anlage 3`.
fn is_footnote(l: &str) -> bool {
    let t = l.trim_start_matches(|c: char| c.is_ascii_digit());
    t.len() < l.len() && l.len() - t.len() <= 2 && {
        let t = t.strip_prefix(')').map(str::trim_start);
        t.is_some_and(|t| t.starts_with("Anlage ") || t.starts_with("Siehe Anlage") || t.starts_with("Ergebnis"))
    }
}

/// Remove headers (→ `PAGE_BREAK`), column markers, footnote lines and the running speaker
/// captions next to a header (`Dr. Gregor Gysi`, `Bundesminister Dr. Wolfgang Schäuble`; they
/// stand before or after the header). A caption must name someone with a turn head in this
/// text or start with a role word.
fn strip_page_noise(lines: &[String], layout: Layout) -> Vec<String> {
    let names: std::collections::HashSet<String> = (0..lines.len())
        .filter_map(|i| detect_head(lines, i))
        .map(|(h, _, _)| h.surname().to_lowercase())
        .collect();
    let unwrapped = layout == Layout::Unwrapped;
    let is_caption = |l: &str| {
        caption_surname(l, unwrapped).is_some_and(|last| {
            names.contains(&last.to_lowercase())
                || CAPTION_ROLES.contains(&l.split_whitespace().next().unwrap_or(""))
        })
    };
    let noise = |l: &str| l.is_empty() || is_column_marker(l) || is_footnote(l);
    let mut drop = vec![false; lines.len()];
    for h in (0..lines.len()).filter(|&h| is_running_header(&lines[h])) {
        // before the header
        if let Some(j) = (h.saturating_sub(4)..h).rev().find(|&j| !noise(&lines[j])) {
            if is_caption(&lines[j]) && !lines.get(j + 1).is_some_and(|n| n.starts_with('(') && n.contains("):")) {
                drop[j] = true;
            }
        }
        // after the header (and its column markers)
        if let Some(j) = (h + 1..(h + 10).min(lines.len())).find(|&j| !noise(&lines[j])) {
            let wrapped_head = lines.get(j + 1).is_some_and(|n| n.starts_with('(') && n.contains("):"));
            if is_caption(&lines[j]) && !is_running_header(&lines[j]) && !wrapped_head {
                drop[j] = true;
            }
        }
    }
    if unwrapped {
        // WP 13: bare name captions after a blank line (page/column break) mid-speech.
        for j in 1..lines.len() {
            if lines[j - 1].is_empty() && !drop[j] && is_caption(&lines[j]) && names.contains(&caption_surname(&lines[j], true).unwrap_or("").to_lowercase()) {
                drop[j] = true;
            }
        }
        // WP 1–2: page captions in parentheses, `(Arndgen)`, `(Präsident Dr. Köhler)`,
        // `(Meyer [Westfalen])` — otherwise they would be taken for interjections.
        for (j, l) in lines.iter().enumerate() {
            if let Some(inner) = paren_caption(l) {
                if is_caption(&inner) {
                    drop[j] = true;
                }
            }
        }
    }
    let mut out = Vec::with_capacity(lines.len());
    for (l, d) in lines.iter().zip(drop) {
        if is_running_header(l) {
            out.push(PAGE_BREAK.to_string());
        } else if d || is_column_marker(l) || is_footnote(l) {
            continue;
        } else {
            out.push(l.clone());
        }
    }
    out
}

const NAME_PARTICLES: &[&str] = &[
    "von", "vom", "van", "der", "den", "de", "del", "della", "di", "da", "du", "zu", "zur", "ten", "ter", "la",
    "le", "dos", "y",
];
const TITLE_TOKENS: &[&str] = &[
    "Dr.", "Prof.", "h.", "c.", "h.c.", "Dr.-Ing.", "Dipl.-Ing.", "Dr.h.c.", "Dipl.", "Ing.", "rer.", "pol.",
    "nat.", "med.", "phil.", "Dres.", "e.", "h.c",
];
/// Role words that may precede a name in a page caption ("Bundeskanzlerin Dr. Angela Merkel").
const CAPTION_ROLES: &[&str] = &[
    "Präsident", "Präsidentin", "Vizepräsident", "Vizepräsidentin", "Alterspräsident", "Alterspräsidentin",
    "Bundeskanzler", "Bundeskanzlerin", "Bundesminister", "Bundesministerin", "Staatsminister",
    "Staatsministerin", "Parl.", "Staatssekretär", "Staatssekretärin", "Minister", "Ministerin",
    "Ministerpräsident", "Ministerpräsidentin",
];

/// A page-top running caption naming the current speaker: `Dr. Gregor Gysi`,
/// `Bundeskanzlerin Dr. Angela Merkel`, `Präsident Dr. Norbert Lammert`.
/// `(Meyer [Westfalen])` → `Meyer (Westfalen)`, for lines wholly in one pair of parentheses.
fn paren_caption(l: &str) -> Option<String> {
    let inner = l.strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.len() > 80 || inner.contains(['(', ')', ':']) {
        return None;
    }
    Some(inner.replace('[', "(").replace(']', ")"))
}

/// With `ort`, a trailing `(Ort)` group is allowed (`Müller (Berlin)`, WP 1–13 captions).
fn caption_surname(l: &str, ort: bool) -> Option<&str> {
    let l = match split_last_group(l) {
        Some((name, o)) if ort && o.len() <= 40 && !o.contains(['(', ')']) => name,
        _ => l,
    };
    if l.len() > 90 || l.contains([':', ',', '(', ')', '!', '?', ';', '–']) || l.ends_with('-') {
        return None;
    }
    let toks: Vec<&str> = l.split_whitespace().collect();
    let toks = if ort && toks.len() > 1 && toks[0] == "Frau" { toks[1..].to_vec() } else { toks };
    if toks.is_empty() || toks.len() > 9 {
        return None;
    }
    for t in &toks {
        let ok = TITLE_TOKENS.contains(t) || NAME_PARTICLES.contains(t) || is_name_word(t);
        if !ok {
            return None;
        }
    }
    let last = *toks.last()?;
    if TITLE_TOKENS.contains(&last) || NAME_PARTICLES.contains(&last) || last.ends_with('.') {
        return None;
    }
    Some(last)
}

// ---------------------------------------------------------------------------------------------
// Step 5: joining wrapped lines

const HYPHEN_SPLIT_CAPS: &[&str] = &[
    "GRÜNEN", "GRÜNE", "BÜNDNIS", "BÜNDNISSES", "LINKEN", "LINKE", "FRAKTIONSLOS", "CDU/CSU",
];

/// Append wrapped line `b` to `a`, undoing end-of-line hyphenation:
/// `Ta-` + `gesordnung` → `Tagesordnung`; `CDU/CSU-` + `Fraktion` keeps the hyphen;
/// `Nord-` + `und Ostsee` keeps `Nord- und`; `BÜNDNIS 90/` + `DIE GRÜNEN` joins without space.
fn join_wrapped(a: &mut String, b: &str) {
    let b = b.trim();
    if b.is_empty() {
        return;
    }
    if a.is_empty() {
        a.push_str(b);
        return;
    }
    if a.ends_with('/') {
        a.push_str(b);
        return;
    }
    if a.ends_with('-') {
        let stem = &a[..a.len() - 1];
        let prev = stem.chars().last();
        if prev.is_some_and(|c| c.is_alphabetic()) {
            let first = b.chars().next().unwrap_or(' ');
            let first_word = b.split_whitespace().next().unwrap_or("");
            if first.is_lowercase() {
                let fw = first_word.trim_end_matches([',', '.', ';']);
                if matches!(fw, "und" | "oder" | "bzw" | "sowie" | "bis" | "als" | "wie" | "noch" | "statt") {
                    a.push(' ');
                } else {
                    a.pop();
                }
                a.push_str(b);
                return;
            }
            let last_word = stem.rsplit(|c: char| c.is_whitespace() || c == '(' || c == '[').next().unwrap_or("");
            let fw: String = first_word.chars().take_while(|c| c.is_alphabetic()).collect();
            let combined = format!("{last_word}{fw}");
            if HYPHEN_SPLIT_CAPS.iter().any(|w| combined.ends_with(w)) && last_word.chars().all(|c| !c.is_lowercase())
            {
                a.pop();
            }
            a.push_str(b);
            return;
        }
    }
    a.push(' ');
    a.push_str(b);
}

fn ends_sentence(s: &str) -> bool {
    let s = s.trim_end();
    s.ends_with(['.', '!', '?', ':', ')', '"', '“', '”', '…', '–', ']', '’', '\''])
}

// ---------------------------------------------------------------------------------------------
// Step 6: interjections

/// If line `i` starts an interjection block, return the index of its last line.
/// The block's parentheses must close exactly at the end of a line; page breaks, blank lines
/// and page captions inside are allowed (they are skipped when collecting the text).
fn interjection_end(lines: &[String], i: usize) -> Option<usize> {
    if !lines[i].starts_with('(') {
        return None;
    }
    let mut depth: i32 = 0;
    let mut j = i;
    while j < lines.len() && j < i + 25 {
        let l = &lines[j];
        let n = l.chars().count();
        for (k, c) in l.chars().enumerate() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth <= 0 {
                        if k + 1 == n {
                            return Some(j);
                        }
                        // closes mid-line: `(Köln), Bündnis 90/Die Grünen, auf:` is no interjection
                        return None;
                    }
                }
                _ => {}
            }
        }
        j += 1;
        if j < lines.len() && is_beginn(&lines[j]) {
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Step 7: turn heads

#[derive(Debug, Clone, PartialEq)]
enum HeadKind {
    /// Presiding officer; the string is the head as written ("Präsident Dr. Norbert Lammert").
    Chair(String),
    Mp,
    Gov,
    Bundesrat,
    /// `Name (Fortsetzung):` — the named speaker continues.
    Continuation,
}

#[derive(Debug, Clone, PartialEq)]
struct Head {
    kind: HeadKind,
    speaker: Speaker,
    /// The party label as written, when it is not in the normalization table.
    unknown_party: Option<String>,
    /// Interjections printed inside the head (`… Bundeskanzler (von der SPD mit Beifall
    /// begrüßt):`); stored as comments of the turn.
    comments: Vec<String>,
}

impl Head {
    fn key(&self) -> String {
        speaker_key(&self.speaker)
    }
    fn surname(&self) -> &str {
        match &self.kind {
            HeadKind::Chair(n) => n.split_whitespace().last().unwrap_or(""),
            _ => self.speaker.nachname.as_deref().unwrap_or(""),
        }
    }
}

fn speaker_key(sp: &Speaker) -> String {
    format!(
        "{} {}",
        sp.vorname.as_deref().unwrap_or("").to_lowercase(),
        sp.nachname.as_deref().unwrap_or("").to_lowercase()
    )
}

fn is_name_word(t: &str) -> bool {
    let mut cs = t.chars();
    let Some(c0) = cs.next() else { return false };
    if !c0.is_uppercase() {
        return false;
    }
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    letters >= 1 && t.chars().all(|c| c.is_alphabetic() || matches!(c, '-' | '.' | '\'' | '’'))
        // "Dr.-Ing." style tokens are titles, not names; reject other dotted forms except initials
        && (!t.ends_with('.') || letters <= 2)
}

/// Words that start colon lines but are never names.
const NOT_NAME_START: &[&str] = &[
    "Frage", "Fragen", "Zu", "Zur", "Antwort", "Anlage", "Tagesordnungspunkt", "Zusatzpunkt", "Punkt",
    "Drucksache", "Abg.", "Abgeordneter", "Abgeordnete", "Beginn", "Schluss", "Schluß", "Betr.", "Betreff",
    "Ich", "Wir", "Sie", "Er", "Es", "Der", "Die", "Das", "Den", "Dem", "Herr", "Frau", "Meine", "Liebe",
    "Sehr", "Gründe", "Gemäß", "Beschlussempfehlung", "Bericht", "Entschließungsantrag", "Änderungsantrag",
    "Antrag", "Erste", "Zweite", "Dritte", "Beratung", "Überweisungsvorschlag", "Ergebnis", "Abstimmung",
    "Namentliche", "Endgültiges", "Vorläufiges", "Liste", "Erklärung", "Berichtigung", "Nein", "Ja",
    "Enthalten", "Mitglieder", "Gesamtherstellung", "Druck", "Vertrieb", "Telefon", "Inhalt", "Einziger",
];

struct Name {
    titel: Option<String>,
    vorname: Option<String>,
    namenszusatz: Option<String>,
    nachname: String,
}

fn parse_name(s: &str) -> Option<Name> {
    let toks: Vec<&str> = s.split_whitespace().collect();
    if toks.is_empty() || toks.len() > 9 {
        return None;
    }
    // "Frau Dr. Probst", "Frau Renger" (WP 1–13 heads and captions)
    let toks = if toks.len() > 1 && toks[0] == "Frau" { &toks[1..] } else { &toks[..] };
    if NOT_NAME_START.contains(&toks[0]) || CHAIR_WORDS.contains(&toks[0]) {
        return None;
    }
    let mut i = 0;
    let mut titel = Vec::new();
    while i < toks.len() && TITLE_TOKENS.contains(&toks[i]) {
        titel.push(toks[i]);
        i += 1;
    }
    let rest = &toks[i..];
    if rest.is_empty() {
        return None;
    }
    for t in rest {
        if !(NAME_PARTICLES.contains(t) || is_name_word(t) || TITLE_TOKENS.contains(t)) {
            return None;
        }
    }
    let last = *rest.last()?;
    if !is_name_word(last) || last.ends_with('.') {
        return None;
    }
    let mut k = rest.len() - 1;
    while k > 0 && NAME_PARTICLES.contains(&rest[k - 1]) {
        k -= 1;
    }
    let zusatz = rest[k..rest.len() - 1].join(" ");
    let vor: Vec<&str> = rest[..k].iter().copied().filter(|t| !TITLE_TOKENS.contains(t)).collect();
    let some = |v: String| (!v.is_empty()).then_some(v);
    Some(Name {
        titel: some(titel.join(" ")),
        vorname: some(vor.join(" ")),
        namenszusatz: some(zusatz),
        nachname: last.to_string(),
    })
}

const LAENDER: &[&str] = &[
    "Baden-Württemberg", "Bayern", "Berlin", "Brandenburg", "Bremen", "Hamburg", "Hessen",
    "Mecklenburg-Vorpommern", "Niedersachsen", "Nordrhein-Westfalen", "Rheinland-Pfalz", "Saarland",
    "Sachsen", "Sachsen-Anhalt", "Schleswig-Holstein", "Thüringen",
];

/// Party labels in turn heads (whitespace and hyphens removed, uppercased) → canonical label.
/// Canonical labels match the rest of the code base (`comments::canonical_party`); historical
/// labels without a modern equivalent keep their own name (PDS, GRÜNE, KPD, …) — party families
/// are mapped later. OCR variants from the WP 1–18 survey are included.
const HEAD_PARTIES: &[(&str, &str)] = &[
    ("CDU/CSU", "CDU/CSU"),
    ("CDTJ/CSU", "CDU/CSU"),
    ("CDUCSU", "CDU/CSU"),
    ("CDU;CSU", "CDU/CSU"),
    ("CDU,CSU", "CDU/CSU"),
    ("CSU/CSU", "CDU/CSU"),
    ("CDU/CDU", "CDU/CSU"),
    ("CDU/CS", "CDU/CSU"),
    ("CDU/SCU", "CDU/CSU"),
    ("CDU", "CDU"),
    ("CSU", "CSU"),
    ("SPD", "SPD"),
    ("SDP", "SPD"),
    ("FDP", "FDP"),
    ("F.D.P.", "FDP"),
    ("F.D.P", "FDP"),
    ("F.D:P.", "FDP"),
    ("FD.P.", "FDP"),
    ("F.DP.", "FDP"),
    ("FPD", "FDP"),
    ("FOP", "FDP"),
    ("BÜNDNIS90/DIEGRÜNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNNIS90/DIEGRÜNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNDNIS90/DIEGRÜNNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNDNIS90/GRÜNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNDNIS90/DIEGRUNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BUNDNIS90/DIEGRÜNEN", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNDNIS90/DIEGRÜNE", "BÜNDNIS 90/DIE GRÜNEN"),
    ("BÜNDNIS90/GRÜNE", "BÜNDNIS 90/GRÜNE"),
    ("GRÜNE/BÜNDNIS90", "BÜNDNIS 90/GRÜNE"),
    ("GRÜNE", "GRÜNE"),
    ("DIEGRÜNEN", "GRÜNE"),
    ("DIELINKE", "DIE LINKE"),
    ("DIELINKE.", "DIE LINKE"),
    ("DIELINKEN", "DIE LINKE"),
    ("LINKE", "DIE LINKE"),
    ("PDS", "PDS"),
    ("GRUPPEDERPDS", "PDS"),
    ("PDS/LINKELISTE", "PDS/Linke Liste"),
    ("PDS/LL", "PDS/Linke Liste"),
    ("FRAKTIONSLOS", "fraktionslos"),
    ("FRAKTIONLOS", "fraktionslos"),
    ("FRAKTONSLOS", "fraktionslos"),
    ("PARTEILOS", "fraktionslos"),
    ("AFD", "AfD"),
    ("KPD", "KPD"),
    ("DP", "DP"),
    ("FVP", "FVP"),
    ("BP", "BP"),
    ("Z", "Z"),
    ("ZENTRUM", "Z"),
    ("WAV", "WAV"),
    ("DRP", "DRP"),
    ("FU", "FU"),
    ("BHE", "GB/BHE"),
    ("GB/BHE", "GB/BHE"),
    ("SSW", "SSW"),
    ("SRP", "SRP"),
    // WP 1–2 groups and Fraktionen (kept under their historical label)
    ("NR", "NR"), // Nationale Rechte (1949–50, then DRP)
    ("BHE-DG", "BHE-DG"), // BHE–Deutsche Gemeinschaft (WP 1 group)
    ("EHE-DG", "BHE-DG"),
    ("DP/DPB", "DP/DPB"), // Deutsche Partei / Deutsche Partei Bayern (1951–53)
    ("DPB", "DP/DPB"),
    ("DA", "DA"), // Demokratische Arbeitsgemeinschaft (FDP split 1956, then FVP)
    ("COU", "CDU"),
    ("KP", "KPD"),
    ("BG/BHE", "GB/BHE"),
    ("GB/BHF", "GB/BHE"),
    ("GH/BHE", "GB/BHE"),
    ("GBBHE", "GB/BHE"),
    // OCR variants seen in WP 1–13 heads
    ("EDP", "FDP"),
    ("SF'D", "SPD"),
    ("SPP", "SPD"),
    ("CDU'CSU", "CDU/CSU"),
    ("CDU/CSÙ", "CDU/CSU"),
    ("CMU/CSU", "CDU/CSU"),
    ("GRUÑE", "GRÜNE"),
    ("GRUNE", "GRÜNE"),
];

fn party_key(raw: &str) -> String {
    let k: String = raw.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_uppercase).collect();
    k.trim_end_matches('/').to_string()
}

/// Normalize a party label from a turn head.
pub fn head_party(raw: &str) -> Option<&'static str> {
    let k = party_key(raw);
    let find = |k: &str| HEAD_PARTIES.iter().find(|(p, _)| party_key(p) == k).map(|(_, c)| *c);
    find(&k)
        // `SPD.` (OCR), `GRÜNE.`
        .or_else(|| find(k.trim_end_matches('.')))
        // Berlin members and guests/Hospitanten of a Fraktion (WP 1–10): `SPD-Gast`, `FDP-Hosp.`
        .or_else(|| {
            ["GAST", "HOSP.", "HOSP", "HOSPITANT"]
                .iter()
                .find_map(|suf| k.strip_suffix(suf).or_else(|| k.strip_prefix(suf)))
                .and_then(find)
        })
}

/// [`head_party`] with OCR-tolerant fallback, for turn heads.
fn head_party_fuzzy(raw: &str) -> Option<&'static str> {
    head_party(raw).or_else(|| fuzzy_party(raw))
}

/// Optimal-string-alignment distance (edits incl. adjacent transpositions).
pub(crate) fn osa_distance(a: &[char], b: &[char]) -> usize {
    let (n, m) = (a.len(), b.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[n][m]
}

/// OCR-damaged labels in heads (`CDU %CSU`, `CDT T/CSU`, `PSD`, `NDP`): compare the letters
/// only against the canonical labels; accept a unique nearest label within 1 edit (2 for long
/// labels). Only for all-caps input, so surnames are never mistaken for parties. Heads only
/// (not ToC lines).
fn fuzzy_party(raw: &str) -> Option<&'static str> {
    if raw.chars().any(|c| c.is_lowercase()) {
        return None;
    }
    let letters = |s: &str| -> Vec<char> { s.chars().filter(|c| c.is_alphabetic()).flat_map(char::to_uppercase).collect() };
    let k = letters(raw);
    if k.len() < 3 {
        return None;
    }
    let mut best: Option<(usize, &'static str)> = None;
    let mut tie = false;
    // Only the large parties: small labels (BP, DP, AfD) are too close to abbreviations like
    // `BPA` or `AA` in ToC lines and too rare to matter.
    for canon in ["CDU/CSU", "SPD", "FDP", "GRÜNE", "BÜNDNIS 90/DIE GRÜNEN", "DIE LINKE", "PDS"] {
        let c = letters(canon);
        let d = osa_distance(&k, &c);
        let limit = if c.len() >= 6 { 2 } else { 1 };
        if d > limit {
            continue;
        }
        match best {
            Some((bd, _)) if d > bd => {}
            Some((bd, _)) if d == bd => tie = true,
            _ => {
                best = Some((d, canon));
                tie = false;
            }
        }
    }
    if tie { None } else { best.map(|(_, c)| c) }
}

/// Unknown labels are only accepted as parties when they look like one (mostly capitals).
fn looks_like_party(raw: &str) -> bool {
    let up = raw.chars().filter(|c| c.is_uppercase()).count();
    let low = raw.chars().filter(|c| c.is_lowercase()).count();
    raw.len() <= 40
        && up >= 2
        && up >= low
        && raw.split_whitespace().count() <= 3
        && !raw.chars().any(|c| c.is_ascii_digit() || matches!(c, '[' | ']' | ':' | ','))
}

const CHAIR_WORDS: &[&str] = &[
    "Präsident", "Präsidentin", "Vizepräsident", "Vizepräsidentin", "Alterspräsident", "Alterspräsidentin",
];

/// First word of a government / Bundesrat / other official role after `Name, `.
const ROLE_WORDS: &[&str] = &[
    "Bundeskanzler", "Bundeskanzlerin", "Vizekanzler", "Bundesminister", "Bundesministerin", "Parl.",
    "Parlamentarischer", "Parlamentarische", "Staatssekretär", "Staatssekretärin", "Staatsminister",
    "Staatsministerin", "Minister", "Ministerin", "Ministerpräsident", "Ministerpräsidentin", "Senator",
    "Senatorin", "Bürgermeister", "Bürgermeisterin", "Erster", "Erste", "Regierender", "Regierende",
    "Präsident", "Präsidentin", "Bundespräsident", "Bundespräsidentin", "Wehrbeauftragter",
    "Wehrbeauftragte", "Beauftragter", "Beauftragte", "Bundesbeauftragter", "Bundesbeauftragte",
    "Staatsrat", "Staatsrätin", "Berichterstatter", "Berichterstatterin", "Bevollmächtigter",
    "Bevollmächtigte", "Generalsekretär", "Schriftführer", "Schriftführerin",
];

/// Split a trailing balanced `( … )` group: `"A (B)"` → `("A", "B")`.
fn split_last_group(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_end();
    if !s.ends_with(')') {
        return None;
    }
    let mut depth = 0;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s[..i].trim_end(), &s[i + 1..s.len() - 1]));
                }
            }
            _ => {}
        }
    }
    None
}

fn name_speaker(n: Name) -> Speaker {
    Speaker {
        titel: n.titel,
        vorname: n.vorname,
        namenszusatz: n.namenszusatz,
        nachname: Some(n.nachname),
        ..Default::default()
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Words that mark a parenthesised group inside a head as an interjection, not a party/Ort.
const HEAD_INTERJECTION_CUES: &[&str] =
    &["Beifall", "begrüßt", "Zuruf", "Heiterkeit", "Lachen", "Unruhe", "Widerspruch", "Glocke", "Abg."];

/// Remove parenthesised interjections from a head: `Gerhard Schröder, Bundeskanzler (von der
/// SPD mit Beifall begrüßt)` → (`Gerhard Schröder, Bundeskanzler`, [`(von der SPD …)`]).
fn strip_head_interjections(s: &str) -> (String, Vec<String>) {
    if !s.contains('(') {
        return (s.to_string(), Vec::new());
    }
    let mut out = String::with_capacity(s.len());
    let mut comments = Vec::new();
    let mut rest = s;
    while let Some(o) = rest.find('(') {
        // balanced group starting at o
        let mut depth = 0;
        let mut close = None;
        for (k, c) in rest[o..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(o + k);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(c) = close else { break };
        let group = &rest[o..=c];
        if HEAD_INTERJECTION_CUES.iter().any(|w| group.contains(w)) {
            out.push_str(rest[..o].trim_end());
            comments.push(group.to_string());
        } else {
            out.push_str(&rest[..=c]);
        }
        rest = &rest[c + 1..];
    }
    out.push_str(rest);
    (collapse_ws(&out), comments)
}

/// Classify a head (the text before the colon, wrapped lines already joined).
fn parse_head(s: &str) -> Option<Head> {
    let (s, comments) = strip_head_interjections(&collapse_ws(s));
    let mut h = parse_head_clean(&s)?;
    h.comments = comments;
    Some(h)
}

fn parse_head_clean(s: &str) -> Option<Head> {
    let s = collapse_ws(s);
    let s = s.trim();
    if s.is_empty() || s.chars().count() > 230 || s.contains(['!', '?', ';', '"', '„', '“']) {
        return None;
    }
    let first = s.split_whitespace().next()?;
    // `Bundespräsident [a. D.] Dr. Frank-Walter Steinmeier`
    if first == "Bundespräsident" || first == "Bundespräsidentin" {
        let mut rest = s[first.len()..].trim();
        let mut role = first.to_string();
        if let Some(r) = rest.strip_prefix("a. D.") {
            role.push_str(" a. D.");
            rest = r.trim();
        }
        let mut sp = name_speaker(parse_name(rest)?);
        sp.rolle_lang = Some(role);
        return Some(Head { kind: HeadKind::Gov, speaker: sp, unknown_party: None, comments: Vec::new() });
    }
    // `Abg. Dr. Schmid (Frankfurt) :` (elections in the constituent session, WP 1–5): MP without party.
    if first == "Abg." {
        let rest = s[first.len()..].trim();
        let (name, ort) = match split_last_group(rest) {
            Some((n, o)) if !o.contains(['(', ')']) && o.len() <= 40 => (n, Some(o)),
            _ => (rest, None),
        };
        if let Some(p) = ort.and_then(head_party) {
            let mut sp = name_speaker(parse_name(name)?);
            sp.fraktion = Some(p.to_string());
            return Some(Head { kind: HeadKind::Mp, speaker: sp, unknown_party: None, comments: Vec::new() });
        }
        let mut sp = name_speaker(parse_name(name)?);
        sp.ortszusatz = ort.map(str::to_string);
        return Some(Head { kind: HeadKind::Mp, speaker: sp, unknown_party: None, comments: Vec::new() });
    }
    if CHAIR_WORDS.contains(&first) {
        let rest = s[first.len()..].trim();
        parse_name(rest)?;
        return Some(Head { kind: HeadKind::Chair(s.to_string()), speaker: Speaker::default(), unknown_party: None, comments: Vec::new() });
    }
    // `Name (Ort) (PARTEI)` / `Name (Land)` / `Name (Fortsetzung)`, optionally `, Rolle`.
    let (base, role) = match s.find(", ") {
        Some(i) => (&s[..i], Some(s[i + 2..].trim())),
        None => (s, None),
    };
    if let Some((before, last)) = split_last_group(base) {
        let last = last.trim();
        let (name_part, ort) = match split_last_group(before) {
            Some((n, o)) => (n, Some(o.trim())),
            None => (before, None),
        };
        let name = parse_name(name_part)?;
        if ort.is_some_and(|o| o.is_empty() || o.len() > 40) {
            return None;
        }
        let mut sp = name_speaker(name);
        sp.ortszusatz = ort.map(str::to_string);
        if let Some(r) = role {
            sp.rolle_lang = Some(r.to_string());
        }
        if last == "Fortsetzung" {
            return Some(Head { kind: HeadKind::Continuation, speaker: sp, unknown_party: None, comments: Vec::new() });
        }
        let gov_role = role.is_some_and(|r| {
            ROLE_WORDS.contains(&r.split_whitespace().next().unwrap_or("")) && crate::zenodo::role_kind(r) != "bundesrat"
        });
        if gov_role && ort.is_none() && !last.is_empty() && last.len() <= 40 && head_party_fuzzy(last).is_none() {
            // `Schmidt (Hamburg), Bundesminister der Verteidigung`: the group is an Ortszusatz.
            if let Some(name) = parse_name(before) {
                let mut sp = name_speaker(name);
                sp.ortszusatz = Some(last.to_string());
                sp.rolle_lang = role.map(str::to_string);
                return Some(Head { kind: HeadKind::Gov, speaker: sp, unknown_party: None, comments: Vec::new() });
            }
        }
        if let Some(land) = LAENDER.iter().find(|l| party_key(l) == party_key(last)) {
            sp.bdland = Some(land.to_string());
            return Some(Head { kind: HeadKind::Bundesrat, speaker: sp, unknown_party: None, comments: Vec::new() });
        }
        if let Some(p) = head_party_fuzzy(last) {
            sp.fraktion = Some(p.to_string());
            return Some(Head { kind: HeadKind::Mp, speaker: sp, unknown_party: None, comments: Vec::new() });
        }
        if looks_like_party(last) {
            return Some(Head { kind: HeadKind::Mp, speaker: sp, unknown_party: Some(last.to_string()), comments: Vec::new() });
        }
        return None;
    }
    // `Name, Rolle` (government, Bundesrat, other officials).
    let role = role?;
    let rw = role.split_whitespace().next()?;
    if !ROLE_WORDS.contains(&rw) || role.chars().count() > 200 {
        return None;
    }
    let name = parse_name(base)?;
    let mut sp = name_speaker(name);
    sp.rolle_lang = Some(role.to_string());
    let kind = if crate::zenodo::role_kind(role) == "bundesrat" {
        if let Some((_, land)) = split_last_group(role) {
            sp.bdland = Some(land.trim().to_string());
        }
        HeadKind::Bundesrat
    } else {
        HeadKind::Gov
    };
    Some(Head { kind, speaker: sp, unknown_party: None, comments: Vec::new() })
}

/// Try to read a turn head starting at line `i` (heads may wrap over up to 3 lines).
/// Returns the head, the index of the line holding the colon, and the text after the colon.
fn detect_head(lines: &[String], i: usize) -> Option<(Head, usize, String)> {
    let l0 = &lines[i];
    let c0 = l0.chars().next()?;
    // `van Delden (CDU/CSU) :`, `von Hassel, Bundesminister …:`
    let particle_start = || NAME_PARTICLES.contains(&l0.split_whitespace().next().unwrap_or(""));
    if !c0.is_uppercase() && !particle_start() {
        return None;
    }
    let mut acc = String::new();
    for j in i..(i + 3).min(lines.len()) {
        let l = &lines[j];
        if l.is_empty() || l == PAGE_BREAK {
            return None;
        }
        if j > i {
            // Only short, unfinished lines wrap into a head.
            let prev = &lines[j - 1];
            if prev.chars().count() > 95 || ends_sentence(prev) && !prev.ends_with(')') {
                return None;
            }
        }
        if let Some(ci) = l.find(':') {
            let mut head = acc.clone();
            join_wrapped(&mut head, &l[..ci]);
            let h = parse_head(&head)?;
            return Some((h, j, l[ci + 1..].trim().to_string()));
        }
        join_wrapped(&mut acc, l);
        if acc.chars().count() > 230 {
            return None;
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Segmentation into turns

#[derive(Debug, Clone, PartialEq)]
enum Item {
    Para(String),
    Comment(String),
}

#[derive(Debug, Clone)]
struct Turn {
    head: Head,
    items: Vec<Item>,
}

impl Turn {
    fn text(&self) -> String {
        let mut s = String::new();
        for it in &self.items {
            if let Item::Para(p) = it {
                if !s.is_empty() {
                    s.push(' ');
                }
                s.push_str(p);
            }
        }
        s
    }
}

struct Segmenter {
    turns: Vec<Turn>,
    /// Items before the first head (dropped, like XML's sitzungsbeginn outside a rede).
    pre: Vec<Item>,
    buf: String,
}

impl Segmenter {
    fn items(&mut self) -> &mut Vec<Item> {
        match self.turns.last_mut() {
            Some(t) => &mut t.items,
            None => &mut self.pre,
        }
    }
    fn flush(&mut self) {
        if !self.buf.is_empty() {
            let p = std::mem::take(&mut self.buf);
            self.items().push(Item::Para(p));
        }
    }
}

/// Split cleaned lines (page noise stripped) into turns.
fn segment(lines: &[String], layout: Layout, stats: &mut TextStats) -> (Vec<Turn>, Vec<Item>) {
    let mut sg = Segmenter { turns: Vec::new(), pre: Vec::new(), buf: String::new() };
    let mut i = 0;
    // Paragraph start: first line, after a blank line / page break, after a finished sentence,
    // an interjection or a head.
    let mut para_start = true;
    while i < lines.len() {
        let l = &lines[i];
        if l == PAGE_BREAK {
            para_start = true;
            i += 1;
            continue;
        }
        if l.is_empty() {
            // A blank line ends a paragraph after a finished sentence or after a short title
            // line ("Befragung der Bundesregierung"); otherwise it is a column/page break.
            let next = lines[i + 1..].iter().find(|n| !n.is_empty() && *n != PAGE_BREAK);
            let title = sg.buf.chars().count() < 80
                && !sg.buf.ends_with('-')
                && next.is_some_and(|n| n.starts_with(|c: char| c.is_uppercase()));
            if ends_sentence(&sg.buf) || title {
                sg.flush();
            }
            para_start = true;
            i += 1;
            continue;
        }
        if para_start || ends_sentence(&sg.buf) || sg.buf.is_empty() {
            if let Some((head, last, rest)) = detect_head(lines, i) {
                sg.flush();
                if let Some(p) = &head.unknown_party {
                    *stats.unknown_parties.entry(p.clone()).or_default() += 1;
                }
                let items = head.comments.iter().cloned().map(Item::Comment).collect();
                sg.turns.push(Turn { head, items });
                sg.buf = rest;
                i = last + 1;
                para_start = sg.buf.is_empty();
                continue;
            }
        }
        if let Some(end) = interjection_end(lines, i) {
            // Keep an unfinished paragraph open across the interjection (it may even split a word).
            if ends_sentence(&sg.buf) {
                sg.flush();
            }
            let mut c = String::new();
            for l in &lines[i..=end] {
                if !l.is_empty() && l != PAGE_BREAK {
                    join_wrapped(&mut c, l);
                }
            }
            sg.items().push(Item::Comment(c));
            i = end + 1;
            para_start = true;
            continue;
        }
        join_wrapped(&mut sg.buf, l);
        para_start = false;
        if layout == Layout::Unwrapped {
            // One paragraph per line; a line ending in a hyphen continues (page break inside a
            // word: `Septem-` / header / caption / `ber 1965`).
            para_start = true;
            if !l.ends_with('-') {
                sg.flush();
            }
        }
        i += 1;
    }
    sg.flush();
    (sg.turns, sg.pre)
}

// ---------------------------------------------------------------------------------------------
// Step 9: agenda items

/// Token (`Punkt`, `Tagesordnungspunkt`, `Zusatzpunkt` …) plus number in a chair paragraph:
/// the agenda id and the byte offset just after the number token.
fn top_call(p: &str) -> Option<(String, usize)> {
    let mut toks: Vec<(usize, &str)> = Vec::new();
    let mut start = None;
    for (i, c) in p.char_indices() {
        if c.is_whitespace() {
            if let Some(st) = start.take() {
                toks.push((i, &p[st..i]));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        toks.push((p.len(), &p[st..]));
    }
    // The call is in the last sentence that names an item (`Damit ist Punkt 5 erledigt. Ich rufe
    // Punkt 6 auf:`); within it the first item counts (`Punkte 3 und 4`).
    let mut sent = 0;
    let mut found: Option<(usize, String, usize)> = None;
    for (k, (_, t)) in toks.iter().enumerate() {
        if k > 0 {
            let prev = toks[k - 1].1;
            let abbr = ["Dr.", "Nr.", "Abs.", "Art.", "Prof.", "Nrn.", "Ziff.", "vom", "v."].contains(&prev);
            if prev.ends_with(['.', '!', '?', ':']) && !abbr && t.starts_with(|c: char| c.is_uppercase()) {
                sent += 1;
            }
        }
        let t = t.trim_matches(|c: char| !c.is_alphanumeric());
        let label = match t {
            "Tagesordnungspunkt" | "Tagesordnungspunkte" | "Punkt" | "Punkte" => "Tagesordnungspunkt",
            "Zusatzpunkt" | "Zusatzpunkte" | "Zusatztagesordnungspunkt" => "Zusatztagesordnungspunkt",
            _ => continue,
        };
        if let Some((end, raw)) = toks.get(k + 1) {
            let n = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let end = end - (raw.len() - raw.trim_end_matches(|c: char| !c.is_alphanumeric()).len());
            if !n.is_empty() && (n.chars().all(|c| c.is_ascii_digit()) || n.chars().all(|c| "IVX".contains(c)))
                && found.as_ref().is_none_or(|(s, _, _)| *s < sent)
            {
                found = Some((sent, format!("{label} {n}"), end));
            }
        }
    }
    found.map(|(_, id, end)| (id, end))
}

/// `Ich rufe den Tagesordnungspunkt 36 auf:` → `Tagesordnungspunkt 36`;
/// `Zusatzpunkt 3` → `Zusatztagesordnungspunkt 3` (XML naming).
fn top_from_text(p: &str) -> Option<String> {
    let calls = p.contains("rufe") && p.contains(" auf");
    let cont = p.contains(" fort") || p.contains("kommen") || p.trim_end().ends_with(':');
    if !(calls || cont) {
        return None;
    }
    top_call(p).map(|(id, _)| id)
}

/// Dashes in agenda lines; `\u{96}` / `\u{97}` are mis-decoded cp1252 en/em dashes in some files.
const DASHES: [char; 5] = ['—', '–', '-', '\u{96}', '\u{97}'];

/// Longest title (chars) kept.
const TITLE_MAX: usize = 500;

/// Strings that end an agenda title inside a paragraph (what follows is a reporter list,
/// referral proposal or chair speech).
const TITLE_CUTS: &[&str] = &[
    "Berichterstatt",
    " Überweisungsvorschlag",
    " Überweisung im vereinfachten",
    " Nach einer interfraktionellen",
    " Nach einer Vereinbarung",
    " Interfraktionell",
    " Das Wort ",
    " Ich eröffne",
    " Ich rufe ",
    " Wir kommen",
    " Es handelt sich",
    " Es liegt",
    " Es liegen",
    " Gemäß ",
    " Zu Beginn",
    " Wir beginnen",
    " Zunächst ",
    " Hierzu ",
    " Dazu ",
    " Redetext",
];

/// Cut `s` at a `— Drucksache …` mark or any `TITLE_CUTS` marker. Returns the head and whether
/// the title ended inside `s`.
fn cut_title(s: &str) -> (&str, bool) {
    let mut end = s.len();
    let mut cut = false;
    if let Some(i) = drucksache_cut(s) {
        end = i;
        cut = true;
    }
    // `(Drucksache 454)`, `(Nr. 3350 der Drucksachen)`, `(Nrn. 3199, 3025 der Drucksachen, Umdruck …)`
    let mut from = 0;
    while let Some(i) = s[from..].find('(') {
        let i = from + i;
        let inner = &s[i + 1..s[i..].find(')').map_or(s.len(), |c| i + c)];
        if (inner.starts_with("Drucksache") || (inner.starts_with("Nr") && inner.contains("Drucksache"))) && i > 0 && i < end {
            end = i;
            cut = true;
            break;
        }
        from = i + 1;
    }
    for m in TITLE_CUTS {
        if let Some(i) = s.find(m) {
            if i > 0 && i < end {
                end = i;
                cut = true;
            }
        }
    }
    (s[..end].trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ':' || c == '—' || c == '–' || c == '\u{96}' || c == '\u{97}'), cut)
}

/// Byte offset of a `— Drucksache …` mark (dash before the word, or paragraph start).
fn drucksache_cut(s: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = s[from..].find("Drucksache") {
        let i = from + i;
        let before = s[..i].trim_end();
        // The dash may be lost in the text; a double space then marks the spot.
        let dashless = s[..i].ends_with("  ") || s[..i].ends_with('\t');
        if before.is_empty() || before.ends_with(DASHES) || dashless {
            return Some(before.trim_end_matches(DASHES).trim_end().len());
        }
        from = i + 10;
    }
    None
}

/// Paragraph that is only a Drucksache reference (`— Drucksache V/4149 —`, `Drucksachen 8/153`).
fn is_drucksache_line(q: &str) -> bool {
    q.trim_start_matches(['—', '–', '-', '\u{96}', '\u{97}', ' ']).starts_with("Drucksache")
}

/// Openings of chair speech (never part of an agenda title).
fn chair_speech_start(q: &str) -> bool {
    const STARTS: &[&str] = &[
        "Ich ", "Wir ", "Das Wort", "Das Haus", "Das ist", "Meine", "Liebe", "Sehr ", "Herr ", "Frau ", "Wird ", "Ist ",
        "Bitte", "Zur ", "Zu ", "Die Aussprache", "Der Ältestenrat", "Es ", "Dann ", "Nun", "Damit", "Zunächst",
        "Wer ", "Wortmeldungen", "Keine ", "Weitere", "Wünscht", "Darf ", "Interfraktionell", "Einverstanden",
        "Nach einer", "Die Fraktion", "Das Präsidium", "Der Ausschuß", "Der Ausschuss", "Hierzu", "Dazu",
        "Unterbrechung", "Abstimmung", "Kolleginnen", "Verehrte",
    ];
    let q = q.trim_start();
    STARTS.iter().any(|s| q.starts_with(s))
}

/// Openers of real agenda titles; needed for weak (colon-less) calls.
fn title_start(q: &str) -> bool {
    const STARTS: &[&str] = &[
        "Beratung", "Erste ", "Zweite ", "Dritte ", "Fragestunde", "Aktuelle Stunde", "Befragung", "Regierungserklärung",
        "Abgabe", "Antrag", "Entwurf", "Unterrichtung", "Bericht", "Wahl", "Eidesleistung", "Mündliche", "Schriftliche",
        "Große Anfrage", "Kleine Anfrage", "Aussprache", "Vereidigung", "Erklärung", "Gesetz", "Verordnung",
        "Sammelübersicht", "Ergänzung", "Änderung", "Tätigkeitsbericht", "Fortsetzung", "Vereinbarte Debatte",
        "Debatte", "Konstituierung", "Feststellung",
    ];
    STARTS.iter().any(|s| q.starts_with(s))
}

/// Drop a footnote marker (`2)`, `*)`) glued to the colon of a call.
fn strip_footnote(q: &str) -> &str {
    let mut it = q.char_indices();
    match (it.next(), it.next()) {
        (Some((_, a)), Some((i, ')'))) if a.is_ascii_digit() || a == '*' => q[i + 1..].trim_start(),
        _ => q,
    }
}

/// Strip a leading page number (`12752 3 a) Erste …`) and a `3.` / `a)` / `ZP 11` enumerator.
fn strip_enumerator(q: &str) -> &str {
    let mut q = q.trim();
    // `ZP 11 Beratung …`, `ZP1 Beratung …`
    if let Some((a, rest)) = q.split_once(' ') {
        if a.starts_with("ZP") && a[2..].chars().all(|c| c.is_ascii_digit()) {
            q = rest.trim_start();
            if a.len() == 2 {
                if let Some((n, rest2)) = q.split_once(' ') {
                    if n.chars().all(|c| c.is_ascii_digit()) {
                        q = rest2.trim_start();
                    }
                }
            }
        }
    }
    if let Some((a, rest)) = q.split_once(' ') {
        if (4..=6).contains(&a.len()) && a.chars().all(|c| c.is_ascii_digit()) {
            q = rest.trim_start();
        }
    }
    // `4 a) Beratung …`
    if let Some((a, rest)) = q.split_once(' ') {
        if a.len() <= 3 && a.chars().all(|c| c.is_ascii_digit()) {
            if let Some((b, rest2)) = rest.split_once(' ') {
                if b.ends_with(')') && b.chars().count() <= 3 {
                    q = rest2.trim_start();
                }
            }
        }
    }
    if let Some((a, rest)) = q.split_once(' ') {
        let a_ok = (a.ends_with(')') || a.ends_with('.')) && a.chars().count() <= 4;
        if a_ok && !rest.is_empty() {
            q = rest.trim_start();
            if let Some((b, rest2)) = q.split_once(' ') {
                if b.ends_with(')') && b.chars().count() <= 4 {
                    q = rest2.trim_start();
                }
            }
        }
    }
    q.trim_start_matches(DASHES).trim_start()
}

/// Title of the agenda item called in `paras[k]` (`top_end` = byte offset after the number there).
/// Looks at the text after the call in the same paragraph and at the following paragraphs.
fn agenda_title(paras: &[&String], k: usize, top_end: usize) -> Option<String> {
    let p = paras[k];
    // The call sentence: from the sentence start before the number token to the paragraph end.
    let before = &p[..top_end];
    let sent_start = before
        .rmatch_indices(['.', '!', '?', ':', '—', '–'])
        .map(|(i, m)| i + m.len())
        .find(|&i| before[i..].trim_start().starts_with(|c: char| c.is_uppercase()))
        .unwrap_or(0);
    let pre = &before[sent_start..];
    let after = &p[top_end..];
    let callseg = format!("{pre}{}", after.split(':').next().unwrap_or(""));
    let bare = matches!(pre.trim_end().rsplit_once(' ').map_or("", |(a, _)| a.trim()), "Tagesordnungspunkt" | "Zusatzpunkt" | "Punkt" | "Zusatztagesordnungspunkt" | "ZP");
    let is_call = (bare || ["rufe", "aufge", "fort mit", "fahren fort", "kommen", "komme", "beginnen", "setzen", "folgt", "behandelt werden"].iter().any(|c| callseg.contains(c)))
        && !pre.contains("bstimm")
        && !after.starts_with(" haben");
    if !is_call {
        return None;
    }
    // Call formula: ends with a colon after the number (strong) or with `auf` / `zur` (weak).
    let colon = after.find(':').filter(|&ci| after[..ci].chars().count() < 60 && !after[..ci].contains(['.', '?']));
    let last_word = after.trim_end_matches(['.', ' ']).rsplit(' ').next().unwrap_or("");
    let (rest, strong) = match colon {
        Some(ci) => (strip_footnote(after[ci + 1..].trim()), true),
        None if p.trim_end().ends_with(':') && (pre.contains("rufe") || pre.contains("komme")) => ("", true),
        None if matches!(last_word, "auf" | "zur" | "zum") => ("", false),
        None => return None,
    };
    collect_title(paras, k, rest, strong)
}

/// Calls without an item number (`Ich rufe auf:` / `Ich komme zur` + `Fragestunde`): the title of
/// the item that is called, if the following paragraphs open with a real title.
fn numberless_title(paras: &[&String], k: usize) -> Option<String> {
    let p = paras[k].trim_end();
    let last_sentence = p.rsplit(['.', '!', '?']).next().unwrap_or(p);
    let call = (p.ends_with("auf:") || p.ends_with("auf :")) && last_sentence.contains("rufe") && !last_sentence.contains("Frage")
        || (p.ends_with(" zur") || p.ends_with(" zum")) && last_sentence.contains("komme") && p.chars().count() < 80;
    if !call || !paras.get(k + 1).is_some_and(|q| title_start(strip_enumerator(q))) {
        return None;
    }
    collect_title(paras, k, "", false)
}

/// Collect an agenda title: `rest` is the text after the call on the call line; the following
/// paragraphs of the chair turn continue it. `strong` calls (ending in a colon) accept any
/// paragraph that is not chair speech; weak ones need a title opening.
fn collect_title(paras: &[&String], k: usize, rest: &str, strong: bool) -> Option<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut closed = false;
    if !rest.is_empty() {
        let rest = strip_enumerator(rest);
        if chair_speech_start(rest) || rest.chars().count() < 3 {
            return None;
        }
        let (head, cut) = cut_title(rest);
        if !head.is_empty() {
            pieces.push(head.to_string());
        }
        closed = cut;
    }
    if !closed {
        // Following paragraphs: up to the Drucksache line when one is close, otherwise the first
        // paragraph plus lowercase continuations.
        let window: Vec<&str> = paras.iter().skip(k + 1).take(7).map(|q| strip_enumerator(q)).collect();
        let dr = window.iter().position(|q| drucksache_cut(q).is_some());
        let bulk_ok = |upto: usize| {
            window[..upto].iter().all(|q| !q.is_empty() && !chair_speech_start(q) && q.chars().count() < 700)
        };
        let first_ok = |q: &str| !q.is_empty() && !chair_speech_start(q) && (strong || title_start(q));
        match dr {
            Some(d) if (d > 0 || !pieces.is_empty() || drucksache_cut(window[0]).is_some_and(|i| i > 0))
                && bulk_ok(if drucksache_cut(window[d]).is_some_and(|i| i > 0) { d + 1 } else { d }) =>
            {
                if pieces.is_empty() && !first_ok(window[0]) {
                    return None;
                }
                for q in &window[..=d] {
                    let (head, cut) = cut_title(q);
                    if !head.is_empty() {
                        pieces.push(head.to_string());
                    }
                    if cut {
                        break;
                    }
                }
            }
            _ => {
                let mut it = window.iter().copied();
                if pieces.is_empty() {
                    let q = it.next()?;
                    if !first_ok(q) {
                        return None;
                    }
                    let (head, cut) = cut_title(q);
                    pieces.push(head.to_string());
                    closed = cut;
                }
                if !closed {
                    for q in it {
                        let lower = q.starts_with(|c: char| c.is_lowercase()) || q.starts_with("betr");
                        if !lower || is_drucksache_line(q) {
                            break;
                        }
                        let (head, cut) = cut_title(q);
                        pieces.push(head.to_string());
                        if cut {
                            break;
                        }
                    }
                }
            }
        }
    }
    let mut title = String::new();
    for q in &pieces {
        join_wrapped(&mut title, q);
    }
    let title = collapse_ws(&title);
    let title = title.trim().trim_end_matches([',', ':', ';', '—', '–', '-', '\u{96}', '\u{97}']).trim();
    if title.chars().count() < 3 {
        return None;
    }
    Some(title.chars().take(TITLE_MAX).collect())
}

fn is_question_time(s: &str) -> bool {
    s.contains("Fragestunde") || s.contains("Befragung der Bundesregierung") || s.contains("Regierungsbefragung")
}

// ---------------------------------------------------------------------------------------------
// Step 8: speech assembly

struct Builder {
    main: Head,
    key: String,
    top_id: Option<String>,
    top_title: Option<String>,
    segments: Vec<Segment>,
    comments: Vec<String>,
}

impl Builder {
    fn push(&mut self, who: SegmentSpeaker, items: &[Item]) {
        let mut paras = Vec::new();
        for it in items {
            match it {
                Item::Para(p) => paras.push(p.clone()),
                Item::Comment(c) => self.comments.push(c.clone()),
            }
        }
        // Consecutive segments of the main speaker are merged.
        if let (SegmentSpeaker::Main, Some(last)) = (&who, self.segments.last_mut()) {
            if matches!(last.speaker, SegmentSpeaker::Main) {
                last.paragraphs.extend(paras);
                return;
            }
        }
        self.segments.push(Segment { speaker: who, paragraphs: paras });
    }

    fn finish(self, rede_id: String, in_anlage: bool) -> Speech {
        Speech {
            rede_id,
            speaker: self.main.speaker,
            top_id: self.top_id,
            top_title: self.top_title,
            in_anlage,
            segments: self.segments,
            comments: self.comments,
            quotes: Vec::new(),
        }
    }
}

/// Chair remarks that start a new speech even if the previous speaker returns
/// (Kurzintervention + Erwiderung). Question time and new agenda items are handled separately.
fn chair_separates(chair_text: &str) -> bool {
    const CUES: &[&str] = &["Kurzintervention", "Erwiderung"];
    CUES.iter().any(|c| chair_text.contains(c))
}

/// The chair remarks before another MP's turn do not give the floor for a new speech
/// ("Nächster Redner ist …", "… für die Fraktion …"), unless they mention a question.
fn admits_question(chair_text: &str) -> bool {
    let question = ["Frage", "frage", "Bemerkung", "estatten", "zulassen"].iter().any(|c| chair_text.contains(c));
    let new_speech = ["Redner", "Fraktion", "spricht", "Aussprache"].iter().any(|c| chair_text.contains(c));
    question || !new_speech
}

struct Assembler<'a> {
    wp: u16,
    session: u32,
    seq: &'a mut u32,
    in_anlage: bool,
    top_id: Option<String>,
    top_title: Option<String>,
    /// Titles from the table of contents, used when the call itself gave none.
    toc: std::collections::HashMap<String, String>,
    question_time: bool,
    out: Vec<Speech>,
}

impl Assembler<'_> {
    fn next_id(&mut self) -> String {
        *self.seq += 1;
        format!("T{:02}{:03}{:04}", self.wp, self.session, *self.seq)
    }

    fn emit(&mut self, b: Option<Builder>) {
        if let Some(b) = b {
            let id = self.next_id();
            self.out.push(b.finish(id, self.in_anlage));
        }
    }

    /// Update the agenda item from a chair turn; returns true when a new item was called.
    fn chair_top(&mut self, t: &Turn) -> bool {
        let mut changed = false;
        let paras: Vec<&String> =
            t.items.iter().filter_map(|i| if let Item::Para(p) = i { Some(p) } else { None }).collect();
        for (k, p) in paras.iter().enumerate() {
            if let Some(id) = top_from_text(p) {
                changed = true;
                self.top_id = Some(id);
                let end = top_call(p).map_or(0, |(_, e)| e);
                self.top_title = agenda_title(&paras, k, end);
                self.question_time = is_question_time(p) || paras.get(k + 1).is_some_and(|n| is_question_time(n));
            } else if let Some(title) = numberless_title(&paras, k) {
                changed = true;
                self.top_id = None;
                self.question_time = is_question_time(&title);
                self.top_title = Some(title);
            } else if (self.question_time || self.top_title.as_deref().is_some_and(is_question_time))
                && (p.contains("in die Aktuelle Stunde ein") || p.contains("eröffne die Aktuelle Stunde"))
            {
                // An Aktuelle Stunde after the Fragestunde is not covered by the Fragestunde's item.
                changed = true;
                self.top_id = None;
                self.question_time = false;
                self.top_title = Some("Aktuelle Stunde".to_string());
            } else if is_question_time(p)
                && (p.contains("rufe") || p.contains("Tagesordnung") || p.contains("kommen") || p.chars().count() < 60)
            {
                // "… zum Tagesordnungspunkt 1 dieser Woche: Befragung der Bundesregierung"
                self.question_time = true;
                changed = true;
            } else if p.contains("eröffne die Aussprache") || p.contains("Aktuelle Stunde") {
                self.question_time = false;
            }
        }
        changed
    }

    fn run(&mut self, turns: &[Turn]) {
        let mut cur: Option<Builder> = None;
        let mut chair_text = String::new();
        let mut top_changed = false;
        for (idx, t) in turns.iter().enumerate() {
            if let HeadKind::Chair(name) = &t.head.kind {
                if self.chair_top(t) {
                    top_changed = true;
                }
                chair_text.push_str(&t.text());
                chair_text.push(' ');
                if let Some(b) = cur.as_mut() {
                    b.push(SegmentSpeaker::Chair(name.clone()), &t.items);
                }
                continue;
            }
            let key = t.head.key();
            let separated = top_changed || chair_separates(&chair_text);
            let same = cur.as_ref().is_some_and(|b| b.key == key);
            let action = match &cur {
                None => 0,
                Some(_) if t.head.kind == HeadKind::Continuation => 1,
                // In question time a minister interrupted by the chair continues unless the chair
                // moved on to a question.
                Some(_) if same && !top_changed && !(self.question_time && (self.in_anlage || chair_text.contains("Frage"))) => 1,
                Some(b) if !separated && !self.question_time && !self.in_anlage && admits_question(&chair_text) => {
                    // Zwischenfrage: the main speaker takes the floor again right after.
                    let next = turns[idx + 1..].iter().find(|n| !matches!(n.head.kind, HeadKind::Chair(_)));
                    if next.is_some_and(|n| n.head.key() == b.key) { 2 } else { 0 }
                }
                _ => 0,
            };
            match action {
                1 => cur.as_mut().unwrap().push(SegmentSpeaker::Main, &t.items),
                2 => cur.as_mut().unwrap().push(SegmentSpeaker::Other(t.head.speaker.clone()), &t.items),
                _ => {
                    let prev = cur.take();
                    self.emit(prev);
                    let mut b = Builder {
                        main: t.head.clone(),
                        key,
                        top_id: self.top_id.clone(),
                        top_title: self.top_title.clone().or_else(|| {
                            self.top_id.as_ref().and_then(|id| self.toc.get(id)).cloned()
                        }),
                        segments: Vec::new(),
                        comments: Vec::new(),
                    };
                    b.push(SegmentSpeaker::Main, &t.items);
                    cur = Some(b);
                }
            }
            chair_text.clear();
            top_changed = false;
        }
        self.emit(cur);
    }
}

// ---------------------------------------------------------------------------------------------
// Annex: speeches "zu Protokoll"

/// Annex blocks (`Anlage N` … next `Anlage M`) holding speeches given to the record.
fn annex_blocks(lines: &[String]) -> Vec<(usize, usize)> {
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.strip_prefix("Anlage ").is_some_and(|n| !n.is_empty() && n.trim().chars().all(|c| c.is_ascii_digit()))
        })
        .map(|(i, _)| i)
        .collect();
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let e = starts.get(k + 1).copied().unwrap_or(lines.len());
        let intro: String = lines[s + 1..e.min(s + 8)].join(" ");
        // Speeches given to the record, and written explanations of vote (§ 31 GO) with heads.
        if intro.contains("Protokoll gegebene Rede") || intro.contains("Erklärung") {
            out.push((s + 1, e));
        }
    }
    out
}

/// `(Tagesordnungspunkt 15)` / `(Zusatztagesordnungspunkt 3)` and the title before it.
fn annex_top(pre: &[Item]) -> (Option<String>, Option<String>) {
    let text: Vec<&str> = pre
        .iter()
        .map(|it| match it {
            Item::Para(p) | Item::Comment(p) => p.as_str(),
        })
        .filter(|s| !s.starts_with("Zu Protokoll gegebene") && !s.starts_with("Erklärung"))
        .collect();
    let text = collapse_ws(&text.join(" "));
    let pos = ["(Tagesordnungspunkt ", "(Zusatztagesordnungspunkt "].iter().filter_map(|k| text.find(k)).min();
    let id = pos.and_then(|p| {
        let mut w = text[p + 1..].split_whitespace();
        let (a, b) = (w.next()?, w.next()?);
        Some(format!("{a} {}", b.trim_end_matches([',', ')'])))
    });
    let title = text[..pos.unwrap_or(text.len())].trim();
    let title = title.strip_prefix("zur Beratung").unwrap_or(title).trim_start_matches(':').trim();
    (id, (!title.is_empty()).then(|| title.chars().take(500).collect()))
}

// ---------------------------------------------------------------------------------------------
// Table of contents (validation only)

/// `3286 B`, `4555* A`, `1111B`, `3286 B, D` — a page reference in a ToC line. Returns the
/// number of tokens it spans starting at `k`, or 0.
fn page_ref_len(toks: &[&str], k: usize) -> usize {
    let t = toks[k].trim_end_matches(',');
    let digits = t.trim_end_matches(|c: char| ('A'..='D').contains(&c)).trim_end_matches('*');
    if digits.is_empty() || digits.len() > 5 || !digits.chars().all(|c| c.is_ascii_digit()) {
        return 0;
    }
    if digits.len() < t.len() && t.ends_with(|c: char| ('A'..='D').contains(&c)) {
        return 1; // `1111B`
    }
    if let Some(n) = toks.get(k + 1) {
        let n = n.trim_end_matches([',', '.']);
        if n.len() == 1 && ('A'..='D').contains(&n.chars().next().unwrap()) {
            return 2;
        }
    }
    // bare page number at the line end (`Anlage 3151`) — only after dot leaders
    0
}

/// Agenda titles listed in the table of contents (WP 11+ list `Tagesordnungspunkt 2:` followed by
/// the title lines up to the first speaker entry / Drucksache line). Keyed by agenda id.
pub fn toc_titles(lines: &[String]) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut cur: Option<(String, Vec<String>, bool)> = None;
    let mut finish = |cur: &mut Option<(String, Vec<String>, bool)>| {
        if let Some((id, pieces, _)) = cur.take() {
            let mut t = String::new();
            for q in &pieces {
                join_wrapped(&mut t, q);
            }
            let t = collapse_ws(&t);
            let t = t.trim().trim_end_matches([',', ':', ';', '—', '–', '-', '\u{96}', '\u{97}']).trim();
            if t.chars().count() >= 3 {
                out.entry(id).or_insert_with(|| t.chars().take(TITLE_MAX).collect());
            }
        }
    };
    for l in lines {
        if l.is_empty() || l == PAGE_BREAK || is_running_header(l) {
            continue;
        }
        let toks: Vec<&str> = l.split_whitespace().collect();
        // A new item header (possibly glued behind the previous entry's page reference).
        if let Some((id, end)) = top_call(l) {
            let rest = l[end..].trim_start();
            let rest = rest.strip_prefix(|c: char| c.is_ascii_lowercase()).map_or(rest, |r| r.trim_start());
            if let Some(rest) = rest.strip_prefix(':') {
                finish(&mut cur);
                let mut pieces = Vec::new();
                let mut closed = false;
                let rest = strip_enumerator(rest.trim());
                if !rest.is_empty() {
                    let (head, cut) = cut_title(rest);
                    if !head.is_empty() {
                        pieces.push(head.to_string());
                    }
                    closed = cut;
                }
                cur = Some((id, pieces, closed));
                continue;
            }
        }
        let Some((_, pieces, closed)) = cur.as_mut() else { continue };
        if *closed {
            continue;
        }
        let has_page = (0..toks.len()).any(|k| page_ref_len(&toks, k) > 0);
        if has_page || pieces.len() >= 6 {
            *closed = true;
            continue;
        }
        let (head, cut) = cut_title(strip_enumerator(l));
        if !head.is_empty() {
            pieces.push(head.to_string());
        }
        *closed = cut;
    }
    finish(&mut cur);
    out
}

/// MP entries (`Name [(Ort)] (PARTEI)` or `Name [(Ort)] PARTEI`, followed by a page reference)
/// in table-of-contents lines.
pub fn toc_mps(lines: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for l in lines {
        let toks: Vec<&str> = l.split_whitespace().collect();
        let mut start = 0;
        let mut k = 0;
        while k < toks.len() {
            let n = page_ref_len(&toks, k);
            if n == 0 {
                k += 1;
                continue;
            }
            let entry: Vec<&str> = toks[start..k]
                .iter()
                .copied()
                .filter(|t| !t.chars().all(|c| c == '.' || c == '…'))
                .collect();
            let entry = entry.join(" ");
            let entry = entry.trim_end_matches(['.', ' ', '…']);
            if let Some(e) = toc_entry(entry) {
                out.push(e);
            }
            k += n;
            // further references `, 3287 A`
            while k < toks.len() {
                let m = page_ref_len(&toks, k);
                if m == 0 && !(toks[k].len() == 2 && toks[k].ends_with(',')) && toks[k] != "," {
                    break;
                }
                k += m.max(1);
            }
            start = k;
        }
    }
    out
}

fn toc_entry(e: &str) -> Option<(String, String)> {
    // `Frau Niggemeyer (CDU), Berichterstatterin`, `Wehner (SPD) (zur Geschäftsordnung)`
    if e.contains("Schriftlich") || e.contains("schriftlich") {
        return None; // written report / statement in the annex, no turn head
    }
    let e = e.split(", ").next().unwrap_or(e);
    let e = match split_last_group(e) {
        Some((before, g)) if head_party(g).is_none() && before.ends_with(')') => before,
        _ => e,
    };
    let (name, party) = if let Some((before, last)) = split_last_group(e) {
        (before, head_party(last)?)
    } else {
        let toks: Vec<&str> = e.split_whitespace().collect();
        (1..=3.min(toks.len().saturating_sub(1))).rev().find_map(|n| {
            let p = head_party(&toks[toks.len() - n..].join(" "))?;
            let cut = e.len() - toks[toks.len() - n..].join(" ").len();
            Some((e[..cut].trim_end(), p))
        })?
    };
    let name = match split_last_group(name) {
        Some((n, _ort)) => n,
        None => name,
    };
    let n = parse_name(name)?;
    let party = if matches!(party, "CDU" | "CSU") { "CDU/CSU" } else { party };
    Some((n.nachname, party.to_string()))
}

// ---------------------------------------------------------------------------------------------
// Entry point

/// Parse one archive text (`<TEXT>` content) into its protocol(s) — usually one, some files hold two.
#[allow(dead_code)] // library entry point; the CLI uses the `_stats` variant
pub fn parse_text_protocol(wp: u16, raw_text: &str, nr: &str, date: &str) -> Result<Vec<Protocol>> {
    parse_text_protocol_stats(wp, raw_text, nr, date).map(|(p, _)| p)
}

pub fn parse_text_protocol_stats(
    wp: u16,
    raw_text: &str,
    nr: &str,
    date: &str,
) -> Result<(Vec<Protocol>, TextStats)> {
    let mut stats = TextStats::default();
    let lines = dedup_layers(normalize_lines(raw_text));
    let spans = split_sessions(&lines);
    if spans.is_empty() {
        stats.missing_beginn += 1;
        bail!("{nr}: no 'Beginn:' line found");
    }
    let nr_session: Option<u32> = nr.split('/').nth(1).and_then(|s| s.trim().parse().ok());
    let mut out = Vec::new();
    // Speech numbering continues across parts of the same session (e.g. a Gedenkstunde
    // printed after the regular sitting in the same file).
    let mut seqs: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    let mut prev_end = 0;
    for (k, sp) in spans.iter().enumerate() {
        let front = prev_end.min(sp.start)..sp.start;
        prev_end = sp.annex_end;
        // The same part printed twice (14/17 repeats its Gedenkstunde): keep the first.
        if spans[..k].iter().any(|o| lines[o.start..o.end] == lines[sp.start..sp.end]) {
            continue;
        }
        if !sp.has_schluss {
            stats.missing_schluss += 1;
        }
        let session = match (spans.len(), sp.number, nr_session) {
            (1, _, Some(n)) => n,
            (_, Some(n), _) => n,
            (_, None, Some(n)) => n,
            _ => bail!("{nr}: cannot determine session number"),
        };
        stats.toc.push((session, toc_mps(&lines[front.clone()])));
        let seq = seqs.entry(session).or_default();
        let layout = layout_for(wp);
        let debate = strip_page_noise(&lines[sp.start..sp.end], layout);
        let (turns, _) = segment(&debate, layout, &mut stats);
        let mut asm = Assembler {
            wp,
            session,
            seq,
            in_anlage: false,
            top_id: None,
            top_title: None,
            toc: toc_titles(&lines[front.clone()]),
            question_time: false,
            out: Vec::new(),
        };
        asm.run(&turns);
        let mut speeches = std::mem::take(&mut asm.out);
        if sp.end < sp.annex_end {
            let annex = &lines[(sp.end + 1).min(sp.annex_end)..sp.annex_end];
            for (s, e) in annex_blocks(annex) {
                let block = strip_page_noise(&annex[s..e], layout);
                let (turns, pre) = segment(&block, layout, &mut stats);
                let (top_id, top_title) = annex_top(&pre);
                let mut asm = Assembler {
                    wp,
                    session,
                    seq,
                    in_anlage: true,
                    top_id,
                    top_title,
                    toc: Default::default(),
                    question_time: true, // every head is its own speech
                    out: Vec::new(),
                };
                let turns: Vec<Turn> =
                    turns.into_iter().filter(|t| !matches!(t.head.kind, HeadKind::Chair(_))).collect();
                asm.run(&turns);
                speeches.append(&mut asm.out);
            }
        }
        out.push(Protocol { wahlperiode: wp, session, date: iso_date(date), speeches });
    }
    Ok((out, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ls(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    const HDR_L: &str = "4548 Deutscher Bundestag – 18. Wahlperiode – 50. Sitzung. Berlin, Mittwoch, den 10. September 2014";
    const HDR_R: &str = "Deutscher Bundestag – 18. Wahlperiode – 50. Sitzung. Berlin, Mittwoch, den 10. September 2014 4549";

    /// A small session in the WP 14–18 layout: ToC, Beginn, chair, speech with interjections,
    /// page break with caption, Zwischenfrage, Kurzintervention, Schluss, annex.
    fn fixture() -> String {
        format!(
            "Plenarprotokoll 18/50\r\nDeutscher Bundestag\r\n\r\nI n h a l t :\r\nDr. Gregor Gysi (DIE LINKE) . . . . 4547 B\r\n\r\n\
50. Sitzung\r\n\r\nBerlin, Mittwoch, den 10. September 2014\r\n\r\nBeginn: 10.31 Uhr\r\n\
Präsident Dr. Norbert Lammert:\r\nDie Sitzung ist eröffnet.\r\n\r\n\
Ich rufe den Tagesordnungspunkt 3 auf:\r\n\r\nBeratung des Antrags zur Ta-\r\ngesordnung\r\n\r\n\
Drucksache 18/123\r\n\r\nDas Wort hat der Kollege Gysi.\r\n\r\n\
Dr. Gregor Gysi (DIE LINKE):\r\nHerr Präsident! Meine Damen und Her-\r\nren! Wir beraten die Ta-\r\n\r\n\
{HDR_L}\r\n\r\nDr. Gregor Gysi\r\n\r\n(A) (C)\r\n\r\n(D)(B)\r\ngesordnung.\r\n\r\n\
(Beifall bei der LINKEN – Volker Kauder\r\n[CDU/CSU]: Das war schon ein blöder An-\r\nfang!)\r\n\r\n\
Ich komme zum Schluss.\r\n\r\n\
Vizepräsidentin Claudia Roth:\r\nHerr Kollege, gestatten Sie eine Zwischenfrage des Kollegen Beck?\r\n\r\n\
Dr. Gregor Gysi (DIE LINKE):\r\nJa.\r\n\r\n\
Volker Beck (Köln) (BÜNDNIS 90/\r\nDIE GRÜNEN):\r\nIst das so?\r\n\r\n\
Dr. Gregor Gysi (DIE LINKE):\r\nJa, das ist so.\r\n\r\n\
Vizepräsidentin Claudia Roth:\r\nDanke. Nächster Redner ist Christian Lange.\r\n\r\n\
Christian Lange, Parl. Staatssekretär beim Bundes-\r\nminister der Justiz und für Verbraucherschutz:\r\n\
Wir lehnen das ab.\r\n\r\n\
Vizepräsidentin Claudia Roth:\r\nZu einer Kurzintervention hat der Kollege Gysi das Wort.\r\n\r\n\
Dr. Gregor Gysi (DIE LINKE):\r\nEine Bemerkung.\r\n\r\n\
Vizepräsidentin Claudia Roth:\r\nZur Erwiderung Herr Lange.\r\n\r\n\
Christian Lange, Parl. Staatssekretär beim Bundesminister der Justiz und für Verbraucherschutz:\r\n\
Danke.\r\n\r\n\
Vizepräsidentin Claudia Roth:\r\nDie Sitzung ist geschlossen.\r\n\r\n(Schluss: 20.59 Uhr)\r\n\r\n\
{HDR_R}\r\n\r\n(A) (C)\r\n\r\nAnlage 1\r\n\r\nListe der entschuldigten Abgeordneten\r\n\
Albsteiger, Katrin CDU/CSU 10.09.2014\r\n\r\n\
Anlage 2\r\n\r\nZu Protokoll gegebene Reden\r\n\r\nzur Beratung des Antrags zur Tagesordnung\r\n\
(Tagesordnungspunkt 15)\r\n\r\n\
Clemens Binninger (CDU/CSU): Nahezu täglich\r\nerhalten wir Nachrichten.\r\n\r\n\
Dr. Kirsten Tackmann (DIE LINKE): Wir lehnen ab.\r\n\
\t50. Sitzung\r\n\tInhaltsverzeichnis\r\n"
        )
    }

    // -- archive wrapper ----------------------------------------------------------------------

    #[test]
    fn archive_doc_and_date() {
        let xml = "<?xml version=\"1.0\"?>\r\n<DOKUMENT>\r\n  <WAHLPERIODE>18</WAHLPERIODE>\r\n  <NR>18/50</NR>\r\n  <DATUM>10.09.2014</DATUM>\r\n  <TEXT>A &amp; B &#252; &lt;x&gt; &bogus;</TEXT>\r\n</DOKUMENT>";
        let d = read_archive_doc(xml).unwrap();
        assert_eq!((d.wahlperiode, d.nr.as_str(), d.date.as_str()), (18, "18/50", "10.09.2014"));
        assert_eq!(d.text, "A & B ü <x> &bogus;");
        assert!(read_archive_doc("<!ELEMENT DOKUMENT ANY>").is_none());
        assert_eq!(iso_date("10.09.2014"), "2014-09-10");
        assert_eq!(iso_date("1.7.1999"), "1999-07-01");
        assert_eq!(iso_date("garbage"), "garbage");
    }

    // -- step 1: normalize ----------------------------------------------------------------------

    #[test]
    fn normalize() {
        let l = normalize_lines("a\u{a0}b\u{ad}c\r\n\tx  \r\nDie Sitzung ist eröffnet .\r\nDr . Thomas, 13 .00 Uhr – –\r\n\tTOP 1\r\n\tAnlagen\r\n");
        assert_eq!(l, vec!["a bc", "x", "Die Sitzung ist eröffnet.", "Dr. Thomas, 13.00 Uhr – –"]);
    }

    #[test]
    fn dedup_doubled_layers() {
        let para = |n: usize| vec![format!("Absatz {n} mit genug Text, damit er als langer Absatz zählt und"), "verdoppelt werden kann, wie es bei einer Seite vorkommt.".to_string(), String::new()];
        let mut doubled = Vec::new();
        for n in 0..10 {
            doubled.extend(para(n));
            doubled.extend(para(n));
        }
        let d = dedup_layers(doubled);
        assert_eq!(d.iter().filter(|l| l.starts_with("Absatz 3 ")).count(), 1);
        // a normal text with one legitimately repeated paragraph is untouched
        let mut normal = Vec::new();
        for n in 0..10 {
            normal.extend(para(n));
        }
        normal.extend(para(3));
        assert_eq!(dedup_layers(normal.clone()), normal);
    }

    // -- step 2/3: sessions ----------------------------------------------------------------------

    #[test]
    fn sessions_and_cut() {
        let lines = normalize_lines(&fixture());
        let spans = split_sessions(&lines);
        assert_eq!(spans.len(), 1);
        let sp = &spans[0];
        assert_eq!(sp.number, Some(50));
        assert!(sp.has_schluss);
        assert_eq!(lines[sp.start], "Präsident Dr. Norbert Lammert:");
        assert_eq!(lines[sp.end], "(Schluss: 20.59 Uhr)");
        assert_eq!(sp.annex_end, lines.len());
        assert_eq!(split_beginn("(Beginn: 21.13 Uhr.)".into()), vec!["Beginn: 21.13 Uhr"]);
        assert_eq!(split_beginn("Beginn: 9.02 Uhr Vizepräsident Scheel: Die Sitzung ist eröffnet.".into()), vec!["Beginn: 9.02 Uhr", "Vizepräsident Scheel: Die Sitzung ist eröffnet."]);
        assert!(is_beginn("Begin: 9.01 Uhr") && is_beginn("Beginn: 9.01") && !is_beginn("Beginn: Wir"));
        assert_eq!(split_beginn("Stenographischer BerichtBeginn: 16.02 Uhr".into()), vec!["Stenographischer Bericht", "Beginn: 16.02 Uhr"]);

        assert!(is_beginn("Beginn: 9.00 Uhr") && is_beginn("Beginn: 13 .00 Uhr") && !is_beginn("Beginn der 90er Jahre"));
        assert!(is_schluss("(Schluß der Sitzung: 13.29 Uhr)") && !is_schluss("Schluss: Wir müssen"));
        // repeated first page → one session; two sessions in one file → two spans
        let rep = ls("1. Sitzung\nBeginn: 9.00 Uhr\n\n1. Sitzung\nBeginn: 9.00 Uhr\nText\n(Schluss: 10.00 Uhr)\n");
        assert_eq!(split_sessions(&rep).len(), 1);
        let mut two = ls("97. Sitzung\nBeginn: 9.00 Uhr\nText\n(Schluß: 10.00 Uhr)\nAnlage\n");
        two.extend(std::iter::repeat_n(String::new(), 70));
        two.extend(ls("Plenarprotokoll\n98. Sitzung\nBeginn: 11.00 Uhr\nText\n(Schluß: 12.00 Uhr)"));
        let s = split_sessions(&two);
        assert_eq!(s.iter().map(|s| s.number).collect::<Vec<_>>(), vec![Some(97), Some(98)]);
        assert!(s[0].annex_end <= s[1].start);
    }

    // -- step 4: page noise ----------------------------------------------------------------------

    #[test]
    fn page_noise() {
        assert!(is_running_header(HDR_L) && is_running_header(HDR_R));
        assert!(is_running_header(&format!("{HDR_R} {HDR_R}")));
        assert!(is_running_header("VI Deutscher Bundestag – 16. Wahlperiode – 100. Sitzung. Berlin, Donnerstag, den 24. Mai 2007"));
        assert!(!is_running_header("Der Deutsche Bundestag hat in der 5. Wahlperiode in seiner Sitzung beschlossen"));
        assert!(is_column_marker("(A) (C)") && is_column_marker("(D)(B)") && is_column_marker("(B)"));
        assert!(!is_column_marker("(A) Text") && !is_column_marker(""));
        assert!(is_footnote("1)  Anlage 2") && !is_footnote("1) Erstens"));
        let lines = ls(&format!(
            "Dr. Gregor Gysi (DIE LINKE):\nText am Ende\n\nBundesminister Dr. Wolfgang Schäuble\n\n{HDR_L}\n\nDr. Gregor Gysi\n\n(A) (C)\n\n(D)(B)\nweiter\n1) Anlage 3\n{HDR_R}\n(A) (C)\nAngela Merkel\nund so weiter"
        ));
        let out = strip_page_noise(&lines, Layout::Wrapped);
        assert_eq!(
            out,
            ls(&format!("Dr. Gregor Gysi (DIE LINKE):\nText am Ende\n\n\n{PAGE_BREAK}\n\n\n\nweiter\n{PAGE_BREAK}\nAngela Merkel\nund so weiter"))
        );
        assert_eq!(caption_surname("Bundeskanzlerin Dr. Angela Merkel", false), Some("Merkel"));
        assert_eq!(caption_surname("Meine Damen und Herren", false), None);
        assert_eq!(caption_surname("die Zukunft", false), None);
        assert_eq!(caption_surname("Müller (Berlin)", false), None);
        assert_eq!(caption_surname("Müller (Berlin)", true), Some("Müller"));
        assert_eq!(caption_surname("Vizepräsident Frau Dr. Probst", true), Some("Probst"));
        assert_eq!(paren_caption("(Meyer [Westfalen])").as_deref(), Some("Meyer (Westfalen)"));
        assert_eq!(paren_caption("(Abg. Renner: Das hat mich gar nicht gewundert!)"), None);
        let l = ls("Arndgen (CDU): Erster Satz\n\n(Arndgen)\nweiter.\n(Beifall)\n(Präsident Dr. Köhler)\nPräsident Dr. Köhler: Gut.");
        assert_eq!(strip_page_noise(&l, Layout::Unwrapped), ls("Arndgen (CDU): Erster Satz\n\nweiter.\n(Beifall)\nPräsident Dr. Köhler: Gut."));
        assert!(is_beginn("Die Sitzung wird um 14 Uhr 45 Minuten durch den Präsidenten Dr. Köhler eröffnet."));
        assert!(!is_beginn("Die Sitzung wird um 16 Uhr 26 Minuten durch den Präsidenten Dr. Köhler wieder eröffnet."));
        assert!(is_beginn("I Die Sitzung wird um 10 Uhr 23 Minuten durch den Präsidenten Dr. Köhler eröffnet."));
        assert!(is_beginn("Die -Sitzung wird um 14 Uhr 5 Minuten durch den Präsidenten Dr. Ehlers eröffnet."));
        let l = normalize_lines("x\nDie Sitzung wird um 10 Uhr durch\nden Präsidenten Dr. Köhler eröffnet.\nPräsident Dr. Köhler: Ja.");
        assert_eq!(l[1], "Die Sitzung wird um 10 Uhr durch den Präsidenten Dr. Köhler eröffnet.");
        assert_eq!(split_sessions(&ls("Inhalt\nAlterspräsident Löbe . . . 1 A\nAlterspräsident Löbe: Meine Damen\nText\n(Schluß der Sitzung: 18 Uhr)"))[0].start, 2);


    }

    // -- step 5: joining -------------------------------------------------------------------------

    #[test]
    fn joining() {
        let j = |a: &str, b: &str| {
            let mut s = a.to_string();
            join_wrapped(&mut s, b);
            s
        };
        assert_eq!(j("Ta-", "gesordnung"), "Tagesordnung");
        assert_eq!(j("die CDU/CSU-", "Fraktion"), "die CDU/CSU-Fraktion");
        assert_eq!(j("Nord-", "und Ostsee"), "Nord- und Ostsee");
        assert_eq!(j("BÜNDNIS 90/", "DIE GRÜNEN"), "BÜNDNIS 90/DIE GRÜNEN");
        assert_eq!(j("BÜNDNIS 90/DIE GRÜ-", "NEN)"), "BÜNDNIS 90/DIE GRÜNEN)");
        assert_eq!(j("das Wort –", "nicht"), "das Wort – nicht");
        assert_eq!(j("Zahl 18/", "2000"), "Zahl 18/2000");
        assert_eq!(j("", "x"), "x");
        assert!(ends_sentence("Ende.") && ends_sentence("auf:") && !ends_sentence("weiter"));
    }

    // -- step 6: interjections -------------------------------------------------------------------

    #[test]
    fn interjections() {
        let l = ls("(Beifall bei der LINKEN – Volker Kauder\n[CDU/CSU]: Das war (sehr) blöd!)\nText");
        assert_eq!(interjection_end(&l, 0), Some(1));
        assert_eq!(interjection_end(&ls("(Beifall)"), 0), Some(0));
        assert_eq!(interjection_end(&ls("(Köln), Bündnis 90/Die Grünen, auf:"), 0), None);
        assert_eq!(interjection_end(&ls("(offen\nbleibt offen"), 0), None);
        assert_eq!(interjection_end(&ls("Text (Beifall)"), 0), None);
        let l = ls(&format!("(Zuruf\n\n{PAGE_BREAK}\nweiter)"));
        assert_eq!(interjection_end(&l, 0), Some(3));
    }

    // -- step 7: heads ---------------------------------------------------------------------------

    #[test]
    fn head_parties() {
        for (raw, c) in [
            ("CDU/CSU", "CDU/CSU"),
            ("CDTJ/CSU", "CDU/CSU"),
            ("CDU/CSU/", "CDU/CSU"),
            ("F.D.P.", "FDP"),
            ("F.D:P.", "FDP"),
            ("FDP", "FDP"),
            ("BÜNDNIS 90/DIE GRÜNEN", "BÜNDNIS 90/DIE GRÜNEN"),
            ("BÜNDNIS 90/DIE GRÜ-NEN", "BÜNDNIS 90/DIE GRÜNEN"),
            ("BÜNDNIS 90/DIE GRÜNNEN", "BÜNDNIS 90/DIE GRÜNEN"),
            ("PDS", "PDS"),
            ("DIE LINKE", "DIE LINKE"),
            ("fraktionslos", "fraktionslos"),
            ("fraktionlos", "fraktionslos"),
        ] {
            assert_eq!(head_party(raw), Some(c), "{raw}");
        }
        assert_eq!(head_party("XYZ"), None);
        assert_eq!(head_party("SPD-Gast"), Some("SPD"));
        assert_eq!(head_party("FDP-Hosp."), Some("FDP"));
        assert_eq!(head_party("Gast CDU/CSU"), Some("CDU/CSU"));
        assert_eq!(head_party("Gast-FDP"), Some("FDP"));
        assert_eq!(head_party("GB-BHE"), Some("GB/BHE"));
        assert_eq!(head_party("DP/ DPB"), Some("DP/DPB"));

        assert_eq!(head_party("SPD."), Some("SPD"));
        assert_eq!(head_party("F.D.P."), Some("FDP"));
        for (raw, c) in [("CDU %CSU", "CDU/CSU"), ("CDT T/CSU", "CDU/CSU"), ("CUD/CSU", "CDU/CSU"), ("SDD", "SPD"), ("CDU/C$U", "CDU/CSU"), ("CRÜNE", "GRÜNE")] {
            assert_eq!(head_party_fuzzy(raw), Some(c), "{raw}");
        }
        assert_eq!(head_party("CDU %CSU"), None);
        assert_eq!(head_party_fuzzy("Kiep"), None);
        assert_eq!(head_party_fuzzy("SP"), None);
        assert_eq!(head_party_fuzzy("BPA"), None);
        assert_eq!(head_party_fuzzy("PSD"), None); // SPD or PDS

        assert!(looks_like_party("NEUE PARTEI") && !looks_like_party("Nicole Gohlke [DIE LINKE]"));
        assert!(!looks_like_party("Havelland"));
    }

    fn head(s: &str) -> Head {
        parse_head(s).unwrap_or_else(|| panic!("no head: {s}"))
    }

    #[test]
    fn heads() {
        let h = head("Dr. Gregor Gysi (DIE LINKE)");
        assert_eq!(h.kind, HeadKind::Mp);
        let sp = &h.speaker;
        assert_eq!(
            (sp.titel.as_deref(), sp.vorname.as_deref(), sp.nachname.as_deref(), sp.fraktion.as_deref()),
            (Some("Dr."), Some("Gregor"), Some("Gysi"), Some("DIE LINKE"))
        );
        let h = head("Harald Petzold (Havelland) (DIE LINKE)");
        assert_eq!(h.speaker.ortszusatz.as_deref(), Some("Havelland"));
        let h = head("Dr. Ursula von der Leyen (CDU/CSU)");
        assert_eq!((h.speaker.namenszusatz.as_deref(), h.speaker.nachname.as_deref()), (Some("von der"), Some("Leyen")));
        assert_eq!(head("Dr. Wolfgang Gerhardt (F.D.P.)").speaker.fraktion.as_deref(), Some("FDP"));
        let h = head("Neue Abgeordnete (NEUE PARTEI)");
        assert_eq!((h.speaker.fraktion.as_deref(), h.unknown_party.as_deref()), (None, Some("NEUE PARTEI")));
        assert_eq!(head("Präsident Dr. Norbert Lammert").kind, HeadKind::Chair("Präsident Dr. Norbert Lammert".into()));
        assert!(matches!(head("Vizepräsidentin Petra Pau").kind, HeadKind::Chair(_)));
        assert!(matches!(head("Alterspräsident Dr. Heinz Riesenhuber").kind, HeadKind::Chair(_)));
        let h = head("Dr. Angela Merkel, Bundeskanzlerin");
        assert_eq!((h.kind.clone(), h.speaker.rolle_lang.as_deref()), (HeadKind::Gov, Some("Bundeskanzlerin")));
        let h = head("Sven Morlok, Staatsminister (Sachsen)");
        assert_eq!((h.kind.clone(), h.speaker.bdland.as_deref()), (HeadKind::Bundesrat, Some("Sachsen")));
        // interjections leaked into heads become comments
        let h = head("Gerhard Schröder, Bundeskanzler (von der SPD und dem BÜNDNIS 90/DIE GRÜNEN mit Beifall begrüßt)");
        assert_eq!((h.kind.clone(), h.speaker.rolle_lang.as_deref()), (HeadKind::Gov, Some("Bundeskanzler")));
        assert_eq!(h.comments, vec!["(von der SPD und dem BÜNDNIS 90/DIE GRÜNEN mit Beifall begrüßt)"]);
        let h = head("Dr. Günther Beckstein, Staatsminister (Bayern) (mit Beifall von der CDU/CSU begrüßt)");
        assert_eq!((h.speaker.rolle_lang.as_deref(), h.speaker.bdland.as_deref()), (Some("Staatsminister (Bayern)"), Some("Bayern")));
        let h = head("Dr. Helmut Kohl (CDU/CSU) (Beifall bei der CDU/CSU)");
        assert_eq!((h.kind.clone(), h.speaker.fraktion.as_deref()), (HeadKind::Mp, Some("CDU/CSU")));
        assert_eq!(detect_head(&ls("van Delden (CDU/CSU) : Herr Kollege"), 0).unwrap().0.speaker.nachname.as_deref(), Some("Delden"));
        let h = head("Schmidt (Hamburg), Bundesminister der Verteidigung");
        assert_eq!((h.kind.clone(), h.speaker.ortszusatz.as_deref()), (HeadKind::Gov, Some("Hamburg")));
        let h = head("Frau Niggemeyer (CDU), Berichterstatterin");
        assert_eq!((h.kind.clone(), h.speaker.fraktion.as_deref(), h.speaker.rolle_lang.as_deref()), (HeadKind::Mp, Some("CDU"), Some("Berichterstatterin")));
        assert_eq!(head("Schmidt (Wuppertal), Bundesminister für Wirtschaft").speaker.ortszusatz.as_deref(), Some("Wuppertal"));
        let h = head("Vizepräsident Frau Dr. Probst");
        assert!(matches!(h.kind, HeadKind::Chair(_)));
        assert_eq!(head("Frau Dr. Wilms, Bundesminister für Bildung und Wissenschaft").speaker.nachname.as_deref(), Some("Wilms"));
        assert_eq!(head("Abg. Dr. Schmid (Frankfurt)").speaker.ortszusatz.as_deref(), Some("Frankfurt"));
        let h = head("Edmund Stoiber (Bayern)");
        assert_eq!((h.kind.clone(), h.speaker.bdland.as_deref()), (HeadKind::Bundesrat, Some("Bayern")));
        assert_eq!(head("Dr. Gregor Gysi (Fortsetzung)").kind, HeadKind::Continuation);
        let h = head("Bundespräsident a. D. Dr. h. c. Joachim Gauck");
        assert_eq!((h.speaker.nachname.as_deref(), h.speaker.rolle_lang.as_deref()), (Some("Gauck"), Some("Bundespräsident a. D.")));
        // colon lines that are not turns
        for s in [
            "Ich rufe die Frage 12 des Abgeordneten Andrej Hunko, Fraktion Die Linke, auf",
            "Zu Frage B 149",
            "Tagesordnungspunkt 1",
            "Beginn",
            "Der Bundestag wolle beschließen",
            "Frage des Abg. Müller (SPD)",
            "Präsident Obama hat gesagt",
            "Herr Kollege Kauder (CDU/CSU)",
            "Dazu sage ich",
        ] {
            assert!(parse_head(s).is_none(), "{s}");
        }
    }

    #[test]
    fn wrapped_heads() {
        let l = ls("Christian Lange, Parl. Staatssekretär beim Bundes-\nminister der Justiz und für Verbraucherschutz:\nText");
        let (h, last, rest) = detect_head(&l, 0).unwrap();
        assert_eq!(h.speaker.rolle_lang.as_deref(), Some("Parl. Staatssekretär beim Bundesminister der Justiz und für Verbraucherschutz"));
        assert_eq!((last, rest.as_str()), (1, ""));
        let l = ls("Volker Beck (Köln) (BÜNDNIS 90/DIE GRÜ-\nNEN): Wir sind dafür.");
        let (h, last, rest) = detect_head(&l, 0).unwrap();
        assert_eq!(h.speaker.fraktion.as_deref(), Some("BÜNDNIS 90/DIE GRÜNEN"));
        assert_eq!((last, rest.as_str()), (1, "Wir sind dafür."));
        // a finished sentence does not wrap into a head
        assert!(detect_head(&ls("Das ist so.\nGysi (DIE LINKE):"), 0).is_none());
        assert!(detect_head(&ls("Ich frage Sie, Herr Minister\nAltmaier: Was?"), 0).is_none());
    }

    // -- steps 5–9: segmentation and assembly ---------------------------------------------------

    fn parse_fixture() -> Protocol {
        let mut ps = parse_text_protocol(18, &fixture(), "18/50", "10.09.2014").unwrap();
        assert_eq!(ps.len(), 1);
        ps.remove(0)
    }

    #[test]
    fn speech_assembly() {
        let p = parse_fixture();
        assert_eq!((p.wahlperiode, p.session, p.date.as_str()), (18, 50, "2014-09-10"));
        let names: Vec<(&str, &str, bool)> = p
            .speeches
            .iter()
            .map(|s| (s.rede_id.as_str(), s.speaker.nachname.as_deref().unwrap_or(""), s.in_anlage))
            .collect();
        assert_eq!(
            names,
            vec![
                ("T180500001", "Gysi", false),
                ("T180500002", "Lange", false),
                ("T180500003", "Gysi", false), // Kurzintervention: own speech
                ("T180500004", "Lange", false), // Erwiderung: own speech
                ("T180500005", "Binninger", true),
                ("T180500006", "Tackmann", true),
            ]
        );
        let g = &p.speeches[0];
        // de-hyphenation across the page break, caption removed, main text only
        assert_eq!(
            g.main_text(),
            "Herr Präsident! Meine Damen und Herren! Wir beraten die Tagesordnung. Ich komme zum Schluss. Ja. Ja, das ist so."
        );
        assert_eq!(g.comments, vec!["(Beifall bei der LINKEN – Volker Kauder [CDU/CSU]: Das war schon ein blöder Anfang!)"]);
        let kinds: Vec<String> = g
            .segments
            .iter()
            .map(|s| match &s.speaker {
                SegmentSpeaker::Main => "M".to_string(),
                SegmentSpeaker::Chair(n) => format!("C:{n}"),
                SegmentSpeaker::Other(o) => format!("O:{}", o.nachname.as_deref().unwrap_or("")),
            })
            .collect();
        assert_eq!(kinds, vec!["M", "C:Vizepräsidentin Claudia Roth", "M", "O:Beck", "M", "C:Vizepräsidentin Claudia Roth"]);
        assert_eq!(g.speaker.fraktion.as_deref(), Some("DIE LINKE"));
        assert_eq!(g.top_id.as_deref(), Some("Tagesordnungspunkt 3"));
        assert_eq!(g.top_title.as_deref(), Some("Beratung des Antrags zur Tagesordnung"));
        let l = &p.speeches[1];
        assert_eq!(l.speaker.fraktion, None);
        assert_eq!(l.main_text(), "Wir lehnen das ab.");
        // annex: TOP from "(Tagesordnungspunkt 15)", inline heads, no bookmark list at the end
        let b = &p.speeches[4];
        assert_eq!(b.top_id.as_deref(), Some("Tagesordnungspunkt 15"));
        assert_eq!(b.main_text(), "Nahezu täglich erhalten wir Nachrichten.");
        assert_eq!(p.speeches[5].main_text(), "Wir lehnen ab.");
    }

    #[test]
    fn question_time_turns_are_separate() {
        let text = "Beginn: 13.00 Uhr\nPräsident Dr. Norbert Lammert:\nWir kommen zum Tagesordnungspunkt 2:\n\nFragestunde\n\n\
Ich rufe die Frage 1 auf. Bitte, Frau Staatsministerin.\n\n\
Dr. Maria Böhmer, Staatsministerin im Auswärtigen\nAmt:\n\nAntwort eins.\n\n\
Präsident Dr. Norbert Lammert:\nZusatzfrage?\n\n\
Wolfgang Gehrcke (DIE LINKE):\nFrage?\n\n\
Dr. Maria Böhmer, Staatsministerin im Auswärtigen\nAmt:\n\nAntwort zwei.\n\n\
Präsident Dr. Norbert Lammert:\nIhre Zeit ist um.\n\n\
Dr. Maria Böhmer, Staatsministerin im Auswärtigen\nAmt:\n\nLetzter Satz.\n\n\
Präsident Dr. Norbert Lammert:\nIch rufe den Tagesordnungspunkt 3 auf:\n\nHaushalt\n\nIch eröffne die Aussprache. Das Wort hat Herr Kauder.\n\n\
Volker Kauder (CDU/CSU):\nRede.\n\n(Schluss: 14.00 Uhr)\n";
        let p = parse_text_protocol(18, text, "18/53", "01.10.2014").unwrap().remove(0);
        let v: Vec<(&str, String, Option<&str>)> = p
            .speeches
            .iter()
            .map(|s| (s.speaker.nachname.as_deref().unwrap(), s.main_text(), s.top_id.as_deref()))
            .collect();
        assert_eq!(
            v,
            vec![
                ("Böhmer", "Antwort eins.".to_string(), Some("Tagesordnungspunkt 2")),
                ("Gehrcke", "Frage?".to_string(), Some("Tagesordnungspunkt 2")),
                ("Böhmer", "Antwort zwei. Letzter Satz.".to_string(), Some("Tagesordnungspunkt 2")),
                ("Kauder", "Rede.".to_string(), Some("Tagesordnungspunkt 3")),
            ]
        );
        assert_eq!(p.speeches[3].top_title.as_deref(), Some("Haushalt"));
    }

    #[test]
    fn titles_flow_into_speeches() {
        let text = "Inhalt:\nTagesordnungspunkt 4:\nBericht der Bundesregierung\nMüller SPD 2401 A\n\n\
Beginn: 13.00 Uhr\nPräsident Dr. Norbert Lammert:\nIch rufe den Tagesordnungspunkt 1 auf: Fragestunde\n— Drucksache 18/1 —\nIch rufe die Frage 1 auf.\n\n\
Dr. Maria Böhmer, Staatsministerin im Auswärtigen\nAmt:\n\nAntwort.\n\n\
Präsident Dr. Norbert Lammert:\nWir treten in die Aktuelle Stunde ein.\n\n\
Volker Kauder (CDU/CSU):\nRede eins.\n\n\
Präsident Dr. Norbert Lammert:\nWir kommen zu Tagesordnungspunkt 4.\n\n\
Wolfgang Gehrcke (DIE LINKE):\nRede zwei.\n\n(Schluss: 14.00 Uhr)\n";
        let p = parse_text_protocol(18, text, "18/53", "01.10.2014").unwrap().remove(0);
        let v: Vec<(String, Option<&str>, Option<&str>)> = p
            .speeches
            .iter()
            .map(|s| (s.main_text(), s.top_id.as_deref(), s.top_title.as_deref()))
            .collect();
        assert_eq!(
            v,
            vec![
                ("Antwort.".to_string(), Some("Tagesordnungspunkt 1"), Some("Fragestunde")),
                ("Rede eins.".to_string(), None, Some("Aktuelle Stunde")),
                ("Rede zwei.".to_string(), Some("Tagesordnungspunkt 4"), Some("Bericht der Bundesregierung")),
            ]
        );
    }

    #[test]
    fn agenda_formulas() {
        assert_eq!(top_from_text("Ich rufe den Tagesordnungspunkt 36 auf:").as_deref(), Some("Tagesordnungspunkt 36"));
        assert_eq!(top_from_text("Ich rufe die Tagesordnungspunkte 1 a und 1 b auf:").as_deref(), Some("Tagesordnungspunkt 1"));
        assert_eq!(top_from_text("Ich rufe Zusatzpunkt 4 auf:").as_deref(), Some("Zusatztagesordnungspunkt 4"));
        assert_eq!(top_from_text("Wir setzen die Beratungen – Tagesordnungspunkt II – fort:").as_deref(), Some("Tagesordnungspunkt II"));
        assert_eq!(top_from_text("Wir kommen nun zum Tagesordnungspunkt 2:").as_deref(), Some("Tagesordnungspunkt 2"));
        assert_eq!(top_from_text("Das steht in Tagesordnungspunkt 5."), None);
        assert!(admits_question("Gestatten Sie eine Zwischenfrage?") && admits_question("Herr Beck.") && admits_question(""));
        assert!(!admits_question("Nächster Redner ist der Kollege Brandt."));
        assert!(chair_separates("Zu einer Kurzintervention Frau Hänsel.") && !chair_separates("Bitte."));
    }

    /// Title of the first call in `paras`.
    fn title_of(paras: &[&str]) -> Option<String> {
        let owned: Vec<String> = paras.iter().map(|s| s.to_string()).collect();
        let refs: Vec<&String> = owned.iter().collect();
        let (k, (_, end)) = refs.iter().enumerate().find_map(|(k, p)| top_call(p).map(|c| (k, c)))?;
        agenda_title(&refs, k, end)
    }

    #[test]
    fn agenda_titles() {
        // 1. title on the call line
        assert_eq!(
            title_of(&["Ich rufe den Tagesordnungspunkt 15 auf: Beratung des Antrags der Fraktion der SPD zur Rente", "Das Wort hat Herr Müller."]).as_deref(),
            Some("Beratung des Antrags der Fraktion der SPD zur Rente")
        );
        assert_eq!(
            title_of(&["Ich rufe Punkt 1 der Tagesordnung auf: Fragestunde", "— Drucksache V/2636 —", "Wir beginnen mit den Fragen."]).as_deref(),
            Some("Fragestunde")
        );
        assert_eq!(
            title_of(&["Wir kommen zu Tagesordnungspunkt 24 auf: Beratung des Antrags der FDP Mehr Netto – Drucksache 14/4468 – Überweisungsvorschlag: Haushaltsausschuss"]).as_deref(),
            Some("Beratung des Antrags der FDP Mehr Netto")
        );
        // 2. multi-paragraph title up to the Drucksache line
        assert_eq!(
            title_of(&[
                "Ich rufe Punkt 3 der Tagesordnung auf:",
                "Zweite und dritte Beratung des von der Bundesregierung eingebrachten",
                "Entwurfs eines Gesetzes zu dem Abkommen vom 3. Mai",
                "— Drucksache V/4149 —",
                "Schriftlicher Bericht des Auswärtigen Ausschusses",
            ])
            .as_deref(),
            Some("Zweite und dritte Beratung des von der Bundesregierung eingebrachten Entwurfs eines Gesetzes zu dem Abkommen vom 3. Mai")
        );
        // title paragraph followed by chair speech
        assert_eq!(
            title_of(&["Ich rufe Punkt 2 auf:", "Beratung des Berichts der Bundesregierung", "Das Wort hat der Herr Bundeskanzler."]).as_deref(),
            Some("Beratung des Berichts der Bundesregierung")
        );
        // 3. continued session
        assert_eq!(
            title_of(&["Wir setzen die unterbrochene Sitzung fort mit Punkt 1 der Tagesordnung:", "Fragestunde", "— Drucksache 8/2969 —"]).as_deref(),
            Some("Fragestunde")
        );
        assert_eq!(
            title_of(&["Meine Damen und Herren, wir kommen dann zu Punkt 1 der Tagesordnung, zur", "Fragestunde", "— Drucksachen V/251 —."]).as_deref(),
            Some("Fragestunde")
        );
        // 4. combined calls: title of the first item
        assert_eq!(
            title_of(&[
                "Ich rufe Tagesordnungspunkt 3 und Zusatzpunkt 4 der Tagesordnung auf:",
                "3. a) Abgabe einer Erklärung der Bundesregierung",
                "Vertrag über die Zukunft",
                "— Drucksache 12/100 —",
            ])
            .as_deref(),
            Some("Abgabe einer Erklärung der Bundesregierung Vertrag über die Zukunft")
        );
        // bare item announcements
        assert_eq!(
            title_of(&["Tagesordnungspunkt 26 g:", "Beratung der Beschlussempfehlung des Petitionsausschusses (2. Ausschuss)", "Sammelübersicht 384 zu Petitionen – Drucksache 17/8472 –"]).as_deref(),
            Some("Beratung der Beschlussempfehlung des Petitionsausschusses (2. Ausschuss) Sammelübersicht 384 zu Petitionen")
        );
        // no title: references, votes, chair speech after the colon
        assert_eq!(title_of(&["Ich rufe Punkt 25 der Tagesordnung auf."]), None);
        assert_eq!(title_of(&["Wir kommen zur Abstimmung zu Tagesordnungspunkt 24: Abstimmung über die Beschlußempfehlung"]), None);
        assert_eq!(title_of(&["Ich schließe die Aussprache über die Tagesordnungspunkte 2 und 3: Wir kommen zur Abstimmung."]), None);
        assert_eq!(title_of(&["Tagesordnungspunkt 7 b: Wir kommen nunmehr zur Einzelberatung und Abstimmung über den Gesetzentwurf"]), None);
        // dashless Drucksache marks, parenthesised references, ZP enumerators, footnote marks
        assert_eq!(
            title_of(&["Ich rufe den Tagesordnungspunkt 2 auf: Fragestunde  Drucksache 14/7116, 14/7137  Gemäß Nr. 10 der Richtlinien rufe ich zunächst die Frage auf"]).as_deref(),
            Some("Fragestunde")
        );
        assert_eq!(
            title_of(&["Ich rufe Punkt 2 der Tagesordnung auf:", "Beratung des Antrags betreffend Durchführung der Bestimmung des § 132 (Drucksache 57).", "Das Wort wird nicht gewünscht."]).as_deref(),
            Some("Beratung des Antrags betreffend Durchführung der Bestimmung des § 132")
        );
        assert_eq!(
            title_of(&["Ich rufe Punkt 8 der Tagesordnung auf:", "Zweite Beratung des Entwurfs eines Gesetzes über X (Nr. 3350 der Drucksachen);", "Mündlicher Bericht des Ausschusses (Nr. 3600 der Drucksachen)."]).as_deref(),
            Some("Zweite Beratung des Entwurfs eines Gesetzes über X")
        );
        assert_eq!(
            title_of(&["Ich rufe die Zusatzpunkte 1 und 2 der Tagesordnung auf: ZP1 Beratung des Antrags der SPD Mordauftrag – Drucksache 11/4057 – ZP2 Beratung des Antrags der Grünen"]).as_deref(),
            Some("Beratung des Antrags der SPD Mordauftrag")
        );
        assert_eq!(
            title_of(&["Ich rufe den Tagesordnungspunkt 13 auf:2)", "Zweite und dritte Beratung des Entwurfs eines Gesetzes über Gerichtsverfahren – Drucksache 17/3802 –"]).as_deref(),
            Some("Zweite und dritte Beratung des Entwurfs eines Gesetzes über Gerichtsverfahren")
        );
        assert_eq!(
            title_of(&["Ich rufe nun die Tagesordnungspunkte 4 a und 4 b auf: 4 a) Beratung der Unterrichtung durch die Bundesregierung Rahmenplan – Drucksache 14/3250 – Überweisungsvorschlag: Ausschuss"]).as_deref(),
            Some("Beratung der Unterrichtung durch die Bundesregierung Rahmenplan")
        );
        assert_eq!(
            title_of(&["Ich rufe den Tagesordnungspunkt 2 auf: Fragestunde \u{96} Drucksache 14/7032 \u{96} Die Frage 1 wird aufgerufen"]).as_deref(),
            Some("Fragestunde")
        );
        assert_eq!(
            title_of(&["Ich rufe den Tagesordnungspunkt 3 auf: Abgabe einer Erklärung der Bundesregierung Es liegt ein Entschließungsantrag vor"]).as_deref(),
            Some("Abgabe einer Erklärung der Bundesregierung")
        );
        // the call is in the last sentence naming an item
        assert_eq!(top_call("Damit ist Punkt 5 erledigt. Ich rufe Punkt 6 der Tagesordnung auf:").map(|c| c.0).as_deref(), Some("Tagesordnungspunkt 6"));
        assert_eq!(top_call("Ich rufe die Punkte 3 und 4 auf:").map(|c| c.0).as_deref(), Some("Tagesordnungspunkt 3"));
    }

    #[test]
    fn numberless_calls() {
        let ps = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
        let p = ps(&["Ich rufe also auf:", "Beratung des Schriftlichen Berichts des Ausschusses über die Verordnung", "— Drucksachen V/270 —", "Wünscht einer der Berichterstatter das Wort?"]);
        let refs: Vec<&String> = p.iter().collect();
        assert_eq!(numberless_title(&refs, 0).as_deref(), Some("Beratung des Schriftlichen Berichts des Ausschusses über die Verordnung"));
        let p = ps(&["Ich komme zur", "Fragestunde", "— Drucksachen V/301 —"]);
        let refs: Vec<&String> = p.iter().collect();
        assert_eq!(numberless_title(&refs, 0).as_deref(), Some("Fragestunde"));
        // a question call is not an agenda item
        let p = ps(&["Ich rufe die Frage IV/13 des Abgeordneten Bartsch auf:", "Trifft es zu, daß die Bundesregierung beschlossen hat?"]);
        let refs: Vec<&String> = p.iter().collect();
        assert_eq!(numberless_title(&refs, 0), None);
    }

    #[test]
    fn toc_agenda_titles() {
        let l = ls("Zusatztagesordnungspunkt 2:\nAussprache über den Mord an zwei Polizisten\nDr. Wallmann, Ministerpräsident 2364 B\n\
Tagesordnungspunkt 2:\nZweite und dritte Beratung des Entwurfs eines Gesetzes (Drucksachen 11/496, 11/1049)\nGanz (CDU/CSU) 2378 A\n\
II Deutscher Bundestag — 11. Wahlperiode — 36. Sitzung. Bonn, den 5. November 1987\n\
Tagesordnungspunkt 3: Fragestunde\n— Drucksache 12/1141 vom 13. September 1991 —\nFrage 1 des Abg. X\n\
Tagesordnungspunkt 4:\nBeratung des Antrags der\nFraktion der SPD zur Rente\nSchmidt (SPD) . . 2400 A Tagesordnungspunkt 5:\nBericht der Bundesregierung\nMüller SPD 2401 A");
        let t = toc_titles(&l);
        assert_eq!(t["Zusatztagesordnungspunkt 2"], "Aussprache über den Mord an zwei Polizisten");
        assert_eq!(t["Tagesordnungspunkt 2"], "Zweite und dritte Beratung des Entwurfs eines Gesetzes");
        assert_eq!(t["Tagesordnungspunkt 3"], "Fragestunde");
        assert_eq!(t["Tagesordnungspunkt 4"], "Beratung des Antrags der Fraktion der SPD zur Rente");
        assert_eq!(t["Tagesordnungspunkt 5"], "Bericht der Bundesregierung");
    }

    #[test]
    fn toc_entries() {
        let l = ls("Schneider (Bremerhaven) (DP) 3286 D, 3287 A Frage 5, Abg. Ritzel:\n\
Ritter von Lex, Staatssekretär . . . 3287 B, D Ritzel (SPD) 3287 D\n\
Wolfgramm (Göttingen) FDP 4533 D\nFrau Beck-Oberdorf GRÜNE 1110 B\nLutz SPD 1111B\n\
Dr. Gregor Gysi (DIE LINKE) . . . . 4547 B\nAnlage 3151\nFrau Dr. Martiny-Glotz SPD 4545 D\n\
Frau Niggemeyer (CDU), Berichterstatterin . . . 1038B\nWehner (SPD) (zur Geschäftsordnung) . . 1043D");

        let v = toc_mps(&l);
        let names: Vec<(&str, &str)> = v.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(
            names,
            vec![
                ("Schneider", "DP"),
                ("Ritzel", "SPD"),
                ("Wolfgramm", "FDP"),
                ("Beck-Oberdorf", "GRÜNE"),
                ("Lutz", "SPD"),
                ("Gysi", "DIE LINKE"),
                ("Martiny-Glotz", "SPD"),
                ("Niggemeyer", "CDU/CSU"),
                ("Wehner", "SPD")
            ]
        );
    }

    #[test]
    fn no_beginn_is_an_error() {
        assert!(parse_text_protocol(18, "nur Inhaltsverzeichnis", "18/1", "01.01.2014").is_err());
    }

    /// Real archive smoke test: `BTVOCAB_DATA=/path/to/data cargo test -- --ignored oldtext`.
    #[test]
    #[ignore]
    fn real_archive_wp18() {
        let dir = std::path::PathBuf::from(std::env::var("BTVOCAB_DATA").unwrap_or_else(|_| "data".into()));
        let Ok(bytes) = std::fs::read(dir.join("raw/archive/pp18.zip")) else {
            println!("pp18.zip missing, skipped");
            return;
        };
        let pa = crate::textarchive::parse_archive(18, &bytes).unwrap();
        let n: usize = pa.protocols.iter().map(|p| p.speeches.len()).sum();
        println!("{} sessions, {n} speeches, failed {:?}", pa.protocols.len(), pa.failed);
        assert!(pa.protocols.len() >= 240 && pa.failed.is_empty());
        assert!(n > 20_000);
    }
}

//! Parse interjection comments ("Beifall bei der SPD", "Zuruf von der AfD: …").
//!
//! Hand-rolled, std-only parser. A comment may hold several events separated by
//! ` – `; a segment becomes a new event only if it starts with a known event
//! keyword or a `Name [PARTY]:` pattern, otherwise it continues the previous
//! heckle's text.
#![allow(dead_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Applause,
    Heckle,
    Laughter,
    Amusement,
    Objection,
    Agreement,
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub kind: Kind,
    pub parties: Vec<&'static str>,
    /// Only individual MPs / "Abgeordneten der X", not the whole Fraktion.
    pub partial: bool,
    pub whole_house: bool,
    pub speaker: Option<String>,
    pub text: Option<String>,
}

/// Lowercase patterns, longest first within a family.
const PARTY_PATTERNS: &[(&str, &str)] = &[
    ("bündnisses 90/die grünen", "BÜNDNIS 90/DIE GRÜNEN"),
    ("bündnis 90/die grünen", "BÜNDNIS 90/DIE GRÜNEN"),
    ("bündnis 90 / die grünen", "BÜNDNIS 90/DIE GRÜNEN"),
    ("die grünen", "BÜNDNIS 90/DIE GRÜNEN"),
    ("grünen", "BÜNDNIS 90/DIE GRÜNEN"),
    ("fraktionslos", "fraktionslos"),
    ("die linken", "DIE LINKE"),
    ("die linke", "DIE LINKE"),
    ("linken", "DIE LINKE"),
    ("linke", "DIE LINKE"),
    ("cdu/csu", "CDU/CSU"),
    ("spd", "SPD"),
    ("fdp", "FDP"),
    ("afd", "AfD"),
    ("bsw", "BSW"),
    // Earlier Wahlperioden (text archives). Interactions map these to the WP's own labels.
    ("cdu", "CDU/CSU"),
    ("csu", "CDU/CSU"),
    ("cdu/csu-fraktion", "CDU/CSU"),
    ("pds", "PDS"),
    ("pds/linke liste", "PDS/Linke Liste"),
    ("bündnis 90/grüne", "BÜNDNIS 90/GRÜNE"),
    ("grüne", "BÜNDNIS 90/DIE GRÜNEN"),
    ("dp", "DP"),
    ("deutschen partei", "DP"),
    ("bp", "BP"),
    ("bayernpartei", "BP"),
    ("zentrum", "Z"),
    ("zentrums", "Z"),
    ("kpd", "KPD"),
    ("fu", "FU"),
    ("wav", "WAV"),
    ("drp", "DRP"),
    ("bhe", "GB/BHE"),
    ("gb/bhe", "GB/BHE"),
    ("fvp", "FVP"),
    ("ssw", "SSW"),
    // Governing parties as a whole; expanded by date in interactions.rs.
    ("regierungsparteien", COALITION),
    ("koalitionsparteien", COALITION),
    ("koalitionsfraktionen", COALITION),
    ("regierungsfraktionen", COALITION),
    ("regierungskoalition", COALITION),
];

/// Pseudo-party for "die Regierungsparteien / Koalitionsfraktionen".
pub const COALITION: &str = "@coalition";

const STRIP_WORDS: &[&str] = &[
    "der", "des", "dem", "den", "bei", "beim", "von", "vom", "gruppe", "fraktion", "im", "und",
    "sowie",
];

fn lower(s: &str) -> String {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// Map a (possibly declined / bracketed) party token to its canonical label.
pub fn canonical_party(s: &str) -> Option<&'static str> {
    let l = lower(s);
    let mut t = l.trim_matches(|c: char| c.is_whitespace() || "[]().,;:".contains(c));
    loop {
        let mut changed = false;
        for w in STRIP_WORDS {
            if let Some(rest) = t.strip_prefix(w) {
                if rest.starts_with(' ') {
                    t = rest.trim_start();
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    PARTY_PATTERNS.iter().find(|(p, _)| *p == t).map(|(_, c)| *c)
}

fn kind_of(word: &str) -> Option<Kind> {
    match word.trim_matches(|c: char| c == ',' || c == ':') {
        "Beifall" => Some(Kind::Applause),
        "Zuruf" | "Zurufe" | "Gegenruf" | "Gegenrufe" | "Zwischenruf" | "Zwischenrufe" => {
            Some(Kind::Heckle)
        }
        "Lachen" => Some(Kind::Laughter),
        "Heiterkeit" => Some(Kind::Amusement),
        "Widerspruch" => Some(Kind::Objection),
        "Zustimmung" => Some(Kind::Agreement),
        _ => None,
    }
}

fn is_filler(word: &str) -> bool {
    matches!(word.trim_matches(','), "und" | "weitere" | "Weitere" | "")
}

fn is_keyword_start(seg: &str) -> bool {
    let mut it = seg.split(' ');
    match it.next() {
        Some("Weitere") | Some("weitere") => it.next().and_then(kind_of).is_some(),
        Some(w) => kind_of(w).is_some(),
        None => false,
    }
}

fn normalize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|&c| c != '\u{AD}')
        .map(|c| match c {
            '\u{A0}' | '\u{202F}' => ' ',
            '\u{2011}' => '-',
            c => c,
        })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
struct Scan {
    whole: Vec<&'static str>,
    partial: Vec<&'static str>,
    saw_abg: bool,
    speaker: Option<String>,
}

fn push_unique(v: &mut Vec<&'static str>, p: &'static str) {
    if !v.contains(&p) {
        v.push(p);
    }
}

/// Find party mentions in order. After "Abgeordneten"/"Abg." or inside a
/// bracket, mentions are partial.
fn scan(rest: &str) -> Scan {
    let chars: Vec<char> = rest.chars().collect();
    let lc: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let mut out = Scan::default();
    let mut partial_mode = false;
    let mut i = 0;
    while i < lc.len() {
        let boundary = i == 0 || !lc[i - 1].is_alphanumeric();
        if !boundary {
            i += 1;
            continue;
        }
        if lc[i..].starts_with(&['a', 'b', 'g']) {
            partial_mode = true;
            out.saw_abg = true;
            i += 3;
            continue;
        }
        let mut matched = None;
        for (pat, canon) in PARTY_PATTERNS {
            let pc: Vec<char> = pat.chars().collect();
            if lc[i..].starts_with(&pc) && lc.get(i + pc.len()).is_none_or(|c| !c.is_alphanumeric())
            {
                matched = Some((pc.len(), *canon));
                break;
            }
        }
        if let Some((len, canon)) = matched {
            let bracketed = i > 0 && lc[i - 1] == '[';
            if bracketed {
                if out.speaker.is_none() {
                    let before: String = chars[..i - 1].iter().collect();
                    if let Some(p) = before.rfind("Abg. ") {
                        let name = before[p + 5..].trim();
                        if !name.is_empty() {
                            out.speaker = Some(name.to_string());
                        }
                    }
                }
                push_unique(&mut out.partial, canon);
            } else if partial_mode {
                push_unique(&mut out.partial, canon);
            } else {
                push_unique(&mut out.whole, canon);
            }
            i += len;
        } else {
            i += 1;
        }
    }
    out
}

fn opt(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() { None } else { Some(t.to_string()) }
}

fn parse_keyword_segment(seg: &str) -> Vec<Event> {
    let (spec, text) = match seg.find(':') {
        Some(p) => (&seg[..p], opt(&seg[p + 1..])),
        None => (seg, None),
    };
    let tokens: Vec<&str> = spec.split(' ').collect();
    let mut kinds: Vec<Kind> = Vec::new();
    let mut n = 0;
    while n < tokens.len() {
        if let Some(k) = kind_of(tokens[n]) {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        } else if !is_filler(tokens[n]) {
            break;
        }
        n += 1;
    }
    let rest = tokens[n..].join(" ");
    let l = lower(&rest);
    let whole_house = l.contains("im ganzen hause") || l.contains("im ganzen haus");
    let sc = scan(&rest);
    let mut events = Vec::new();
    for kind in kinds {
        let (speaker, text) = if kind == Kind::Heckle {
            (sc.speaker.clone(), text.clone())
        } else {
            (None, None)
        };
        let mk = |parties: Vec<&'static str>, partial: bool| Event {
            kind,
            parties,
            partial,
            whole_house,
            speaker: speaker.clone(),
            text: text.clone(),
        };
        if sc.whole.is_empty() && sc.partial.is_empty() {
            events.push(mk(vec![], sc.saw_abg));
        } else {
            if !sc.whole.is_empty() {
                events.push(mk(sc.whole.clone(), false));
            }
            if !sc.partial.is_empty() {
                events.push(mk(sc.partial.clone(), true));
            }
        }
    }
    events
}

/// `Name [PARTY]: text` -> (name, party, text)
fn parse_named(seg: &str) -> Option<(String, &'static str, Option<String>)> {
    let p = seg.find(':')?;
    let prefix = seg[..p].trim();
    if !prefix.ends_with(']') || prefix.chars().count() > 100 {
        return None;
    }
    let lb = prefix.rfind('[')?;
    let party = canonical_party(&prefix[lb + 1..prefix.len() - 1])?;
    let name = prefix[..lb].trim();
    if name.is_empty() {
        return None;
    }
    Some((name.to_string(), party, opt(&seg[p + 1..])))
}

fn other_event(seg: &str) -> Event {
    let sc = scan(seg);
    let mut parties = sc.whole.clone();
    for p in &sc.partial {
        push_unique(&mut parties, p);
    }
    Event {
        kind: Kind::Other,
        partial: !sc.partial.is_empty() || (parties.is_empty() && sc.saw_abg),
        parties,
        whole_house: false,
        speaker: None,
        text: opt(seg),
    }
}

pub fn parse(comment: &str) -> Vec<Event> {
    let norm = normalize(comment);
    let mut s = norm.as_str();
    if let Some(r) = s.strip_prefix('(') {
        s = r;
    }
    if let Some(r) = s.strip_suffix(')') {
        s = r;
    }
    let mut events: Vec<Event> = Vec::new();
    let mut last_start = 0usize;
    let mut prev_heckle = false;
    for seg in s.split(" – ") {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        let start = events.len();
        if is_keyword_start(seg) {
            events.extend(parse_keyword_segment(seg));
        } else if let Some((name, party, text)) = parse_named(seg) {
            events.push(Event {
                kind: Kind::Heckle,
                parties: vec![party],
                partial: true,
                whole_house: false,
                speaker: Some(name),
                text,
            });
        } else if prev_heckle {
            for e in &mut events[last_start..] {
                e.text = Some(match e.text.take() {
                    Some(t) => format!("{t} – {seg}"),
                    None => seg.to_string(),
                });
            }
            continue;
        } else {
            events.push(other_event(seg));
        }
        last_start = start;
        prev_heckle = events[start..].iter().all(|e| e.kind == Kind::Heckle);
    }
    if events.is_empty() {
        events.push(Event {
            kind: Kind::Other,
            parties: vec![],
            partial: false,
            whole_house: false,
            speaker: None,
            text: opt(comment),
        });
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    const GREEN: &str = "BÜNDNIS 90/DIE GRÜNEN";

    fn one(c: &str) -> Event {
        let v = parse(c);
        assert_eq!(v.len(), 1, "{c}: {v:?}");
        v.into_iter().next().unwrap()
    }

    #[test]
    fn applause_multi_party_with_partial_split() {
        let v = parse("(Beifall bei der SPD sowie bei Abgeordneten des BÜNDNISSES 90/DIE GRÜNEN und der FDP)");
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].kind, &v[0].parties[..], v[0].partial), (Kind::Applause, &["SPD"][..], false));
        assert_eq!(v[1].parties, vec![GREEN, "FDP"]);
        assert!(v[1].partial);
    }

    #[test]
    fn applause_sowie_abg_individual() {
        let v = parse("(Beifall bei der SPD sowie der Abg. Emmi Zeulner [CDU/CSU])");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].parties, vec!["SPD"]);
        assert!(!v[0].partial);
        assert_eq!(v[1].parties, vec!["CDU/CSU"]);
        assert!(v[1].partial);
    }

    #[test]
    fn simple_applause_variants() {
        let e = one("(Beifall beim BÜNDNIS 90/DIE GRÜNEN)");
        assert_eq!((e.kind, e.parties, e.partial), (Kind::Applause, vec![GREEN], false));
        assert_eq!(one("(Beifall bei der LINKEN)").parties, vec!["DIE LINKE"]);
        assert_eq!(one("(Beifall bei der Linken)").parties, vec!["DIE LINKE"]);
        assert_eq!(one("(Beifall bei der AfD)").parties, vec!["AfD"]);
        let e = one("(Beifall bei Abgeordneten der CDU/CSU)");
        assert!(e.partial);
        assert_eq!(e.parties, vec!["CDU/CSU"]);
    }

    #[test]
    fn named_heckle() {
        let e = one("(Dr. Michael Espendiller [AfD]: Nicht besonders erfolgreich!)");
        assert_eq!(e.kind, Kind::Heckle);
        assert_eq!(e.parties, vec!["AfD"]);
        assert_eq!(e.speaker.as_deref(), Some("Dr. Michael Espendiller"));
        assert_eq!(e.text.as_deref(), Some("Nicht besonders erfolgreich!"));
    }

    #[test]
    fn named_heckle_then_zuruf_des_abg() {
        let v = parse("(Friedrich Merz [CDU/CSU]: Ist er das, oder ist er das nicht? – Zuruf des Abg. Christoph de Vries [CDU/CSU])");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].speaker.as_deref(), Some("Friedrich Merz"));
        assert_eq!(v[0].text.as_deref(), Some("Ist er das, oder ist er das nicht?"));
        assert_eq!(v[1].kind, Kind::Heckle);
        assert_eq!(v[1].speaker.as_deref(), Some("Christoph de Vries"));
        assert_eq!(v[1].text, None);
        assert!(v[1].partial);
    }

    #[test]
    fn zuruf_group() {
        let e = one("(Zuruf von der AfD: Ist doch so!)");
        assert_eq!((e.kind, e.parties.clone(), e.partial), (Kind::Heckle, vec!["AfD"], false));
        assert_eq!(e.text.as_deref(), Some("Ist doch so!"));
        assert_eq!(one("(Zurufe von der LINKEN)").parties, vec!["DIE LINKE"]);
        assert_eq!(one("(Zurufe vom BÜNDNIS 90/DIE GRÜNEN: Oh!)").parties, vec![GREEN]);
        assert_eq!(one("(Zuruf von der AfD)").text, None);
    }

    #[test]
    fn other_kinds() {
        assert_eq!(one("(Heiterkeit bei der CDU/CSU)").kind, Kind::Amusement);
        assert_eq!(one("(Lachen bei der AfD)").kind, Kind::Laughter);
        let e = one("(Widerspruch bei Abgeordneten der SPD)");
        assert_eq!((e.kind, e.partial), (Kind::Objection, true));
        let e = one("(Beifall im ganzen Hause)");
        assert!(e.whole_house && e.parties.is_empty());
        assert_eq!(one("(Zustimmung bei der FDP)").kind, Kind::Agreement);
    }

    #[test]
    fn heiterkeit_und_beifall() {
        let v = parse("(Heiterkeit und Beifall bei der SPD, der CDU/CSU, der FDP, der LINKEN und dem BÜNDNIS 90/DIE GRÜNEN)");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].kind, Kind::Amusement);
        assert_eq!(v[1].kind, Kind::Applause);
        assert_eq!(v[1].parties, vec!["SPD", "CDU/CSU", "FDP", "DIE LINKE", GREEN]);
    }

    #[test]
    fn applause_then_named_heckles() {
        let v = parse("(Beifall bei der SPD sowie bei Abgeordneten des BÜNDNISSES 90/DIE GRÜNEN – Gabriele Katzmarek [SPD]: Oh! Hört! Hört! – Beate Müller-Gemmeke [BÜNDNIS 90/DIE GRÜNEN]: Hört! Hört!)");
        assert_eq!(v.len(), 4);
        assert_eq!(v[2].speaker.as_deref(), Some("Gabriele Katzmarek"));
        assert_eq!(v[3].parties, vec![GREEN]);
    }

    #[test]
    fn heckle_text_with_dash_is_continued() {
        let e = one("(Tino Chrupalla [AfD]: Ja – das ist so – wirklich!)");
        assert_eq!(e.text.as_deref(), Some("Ja – das ist so – wirklich!"));
    }

    #[test]
    fn bracket_with_city() {
        let e = one("(Marcus Weinberg [Hamburg] [CDU/CSU]: Natürlich! Die Geringverdiener zahlen keine Beiträge mehr!)");
        assert_eq!(e.speaker.as_deref(), Some("Marcus Weinberg [Hamburg]"));
        assert_eq!(e.parties, vec!["CDU/CSU"]);
        let e = one("(Zuruf des Abg. Marcus Weinberg [Hamburg] [CDU/CSU])");
        assert_eq!(e.speaker.as_deref(), Some("Marcus Weinberg [Hamburg]"));
    }

    #[test]
    fn gegenruf_and_weitere_zurufe() {
        let v = parse("(Alexander Hoffmann [CDU/CSU]: Schön verdreht! – Gegenruf des Abg. Sebastian Hartmann [SPD]: Das ist die Wahrheit!)");
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].kind, Kind::Heckle);
        assert_eq!(v[1].parties, vec!["SPD"]);
        let v = parse("(Dr. Alexander Gauland [AfD]: Hören Sie mit dem Quatsch auf! – Weitere Zurufe von der AfD)");
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].parties, vec!["AfD"]);
    }

    #[test]
    fn fraktionslos_and_individuals() {
        let v = parse("(Beifall bei der AfD sowie des Abg. Thomas Seitz [fraktionslos])");
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].parties, vec!["fraktionslos"]);
        assert!(v[1].partial);
        let v = parse("(Beifall bei der FDP sowie der Abg. Ulli Nissen [SPD] und Steffi Lemke [BÜNDNIS 90/DIE GRÜNEN])");
        assert_eq!(v[1].parties, vec!["SPD", GREEN]);
        let e = one("(Beifall der Abg. Kerstin Vieregge [CDU/CSU])");
        assert!(e.partial);
    }

    #[test]
    fn die_linke_bracket_and_dative() {
        assert_eq!(one("(Caren Lay [DIE LINKE]: Sie verteidigen den Leerstand!)").parties, vec!["DIE LINKE"]);
        assert_eq!(one("(Dr. Fabian Fahl [Die Linke]: Das war ja nicht unsere Idee!)").parties, vec!["DIE LINKE"]);
        let v = parse("(Beifall bei der SPD und dem BÜNDNIS 90/DIE GRÜNEN sowie bei Abgeordneten der LINKEN)");
        assert_eq!(v[0].parties, vec!["SPD", GREEN]);
        assert_eq!(v[1].parties, vec!["DIE LINKE"]);
    }

    #[test]
    fn soft_hyphen_and_whitespace() {
        let e = one("(Sandra \u{AD}Weeser [FDP]: Manche   arbeiten gerne!)");
        assert_eq!(e.speaker.as_deref(), Some("Sandra Weeser"));
    }

    #[test]
    fn melden_sich_is_other() {
        let e = one("(Abg. Caren Lay [DIE LINKE] und Canan Bayram [BÜNDNIS 90/DIE GRÜNEN] melden sich zu einer Zwischenfrage)");
        assert_eq!(e.kind, Kind::Other);
        assert_eq!(e.parties, vec!["DIE LINKE", GREEN]);
    }

    #[test]
    fn garbage_never_panics() {
        for c in ["", "()", "(", "xyz", "(: )", "(Beifall)", "(–)", "(Beifall bei der [)"] {
            assert!(!parse(c).is_empty(), "{c}");
        }
        assert_eq!(one("(Beifall)").parties.len(), 0);
        assert_eq!(one("(Irgendwas Unbekanntes)").kind, Kind::Other);
    }

    #[test]
    fn canonical_party_forms() {
        for (s, c) in [
            ("der SPD", "SPD"),
            ("der CDU/CSU", "CDU/CSU"),
            ("des BÜNDNISSES 90/DIE GRÜNEN", GREEN),
            ("beim BÜNDNIS 90/DIE GRÜNEN", GREEN),
            ("[BÜNDNIS 90/DIE GRÜNEN]", GREEN),
            ("der LINKEN", "DIE LINKE"),
            ("DIE LINKE", "DIE LINKE"),
            ("Die Linke", "DIE LINKE"),
            ("Gruppe Die Linke", "DIE LINKE"),
            ("der FDP", "FDP"),
            ("der AfD", "AfD"),
            ("des BSW", "BSW"),
            ("beim BSW", "BSW"),
            ("der Gruppe BSW", "BSW"),
            ("[fraktionslos]", "fraktionslos"),
            ("der CDU", "CDU/CSU"),
            ("beim Zentrum", "Z"),
            ("der KPD", "KPD"),
            ("der DP", "DP"),
        ] {
            assert_eq!(canonical_party(s), Some(c), "{s}");
        }
        assert_eq!(canonical_party("Hamburg"), None);
    }

    const SAMPLE: &str = "(Beifall bei der SPD sowie der Abg. Emmi Zeulner [CDU/CSU])
(Dr. Michael Espendiller [AfD]: Nicht besonders erfolgreich!)
(Beifall beim BÜNDNIS 90/DIE GRÜNEN)
(Beifall bei der SPD sowie bei Abgeordneten des BÜNDNISSES 90/DIE GRÜNEN – Gabriele Katzmarek [SPD]: Oh! Hört! Hört! – Beate Müller-Gemmeke [BÜNDNIS 90/DIE GRÜNEN]: Hört! Hört!)
(Beifall bei der LINKEN)
(Friedrich Merz [CDU/CSU]: Ist er das, oder ist er das nicht? – Zuruf des Abg. Christoph de Vries [CDU/CSU])
(Beifall bei der AfD)
(Beifall beim BÜNDNIS 90/DIE GRÜNEN sowie bei Abgeordneten der SPD und der FDP)
(Beifall bei der FDP und der SPD)
(Zurufe von der SPD)
(Beifall bei der CDU/CSU, der SPD, der FDP, der LINKEN und dem BÜNDNIS 90/DIE GRÜNEN sowie bei Abgeordneten der AfD)
(Zuruf des Abg. Alexander Throm [CDU/CSU])
(Beifall bei der CDU/CSU sowie der Abg. Ingrid Arndt-Brauer [SPD])
(Beifall bei Abgeordneten der LINKEN)
(Beifall bei Abgeordneten der CDU/CSU und des BÜNDNISSES 90/DIE GRÜNEN – Lachen bei Abgeordneten der AfD)
(Zuruf von der LINKEN: Hört! Hört!)
(Heiterkeit und Beifall bei der SPD, der CDU/CSU, der FDP, der LINKEN und dem BÜNDNIS 90/DIE GRÜNEN)
(Heiterkeit und Beifall bei Abgeordneten der FDP)
(Beifall bei der AfD sowie des Abg. Thomas Seitz [fraktionslos])
(Marcus Weinberg [Hamburg] [CDU/CSU]: Natürlich! Die Geringverdiener zahlen keine Beiträge mehr!)
(Beifall bei der LINKEN – Matthias W. Birkwald [DIE LINKE]: Sehr richtig! Sehr richtig!)
(Lachen bei Abgeordneten der SPD – Bernd Rützel [SPD]: Die Leute wissen es doch! – Jürgen Kretz [BÜNDNIS 90/DIE GRÜNEN]: So ein Unsinn!)
(Widerspruch beim BÜNDNIS 90/DIE GRÜNEN – Dr. Sandra Detzer [BÜNDNIS 90/DIE GRÜNEN]: Das ist alles nur in Ihrem Kopf! – Zuruf des Abg. Dr. Martin Rosemann [SPD])
(Heiterkeit des Abg. Johannes Wagner [BÜNDNIS 90/DIE GRÜNEN])
(Abg. Caren Lay [DIE LINKE] und Canan Bayram [BÜNDNIS 90/DIE GRÜNEN] melden sich zu einer Zwischenfrage)
(Beifall der Abg. Antje Lezius [CDU/CSU] und Mechthild Rawert [SPD] – Mechthild Rawert [SPD]: Gleichstellung ist alles!)
(Beifall bei der Linken sowie bei Abgeordneten des BÜNDNISSES 90/DIE GRÜNEN)
(Beifall bei der SPD sowie bei Abgeordneten der CDU/CSU und des BÜNDNISSES 90/DIE GRÜNEN)
(Zuruf von der CDU/CSU)
(Beifall bei der FDP sowie der Abg. Michael Schrodi [SPD] und Bruno Hönel [BÜNDNIS 90/DIE GRÜNEN] – Matthias Hauer [CDU/CSU]: Ha! Habt ihr nicht jedes Jahr gemacht!)
(Weitere Zurufe von der LINKEN)
(Zuruf der Abg. Frauke Heiligenstadt [SPD])
(Dr. Fabian Fahl [Die Linke]: Das war ja nicht unsere Idee!)
(Beifall im ganzen Hause)
(Widerspruch bei der SPD)
(Zurufe vom BÜNDNIS 90/DIE GRÜNEN: Oah!)
(Beifall bei der SPD und der CDU/CSU sowie bei Abgeordneten der FDP)
(Alexander Hoffmann [CDU/CSU]: Schön verdreht! – Gegenruf des Abg. Sebastian Hartmann [SPD]: Das ist die Wahrheit!)
(Irgendein unbekannter Vermerk)";

    #[test]
    fn embedded_sample_other_share_below_10_percent() {
        let lines: Vec<&str> = SAMPLE.lines().collect();
        let other = lines
            .iter()
            .filter(|l| parse(l).iter().any(|e| e.kind == Kind::Other))
            .count();
        assert!((other as f64) / (lines.len() as f64) < 0.10, "{other}/{}", lines.len());
    }

    /// Throwaway: `cargo test -- --ignored --nocapture comment_samples_file`
    #[test]
    #[ignore]
    fn comment_samples_file() {
        let p = "/home/sebi/.hermes/cache/scratch/claude-1000/-home-sebi-projects-btvocab/1e13768c-a0b1-4e35-aabe-b5ac08b0066a/scratchpad/comment_samples.txt";
        let Ok(txt) = std::fs::read_to_string(p) else { return };
        let lines: Vec<&str> = txt.lines().filter(|l| !l.trim().is_empty()).collect();
        let bad: Vec<&&str> = lines
            .iter()
            .filter(|l| parse(l).iter().any(|e| e.kind == Kind::Other))
            .collect();
        for b in &bad {
            println!("OTHER: {b}");
        }
        println!("Other share: {}/{} = {:.2}%", bad.len(), lines.len(), 100.0 * bad.len() as f64 / lines.len() as f64);
    }
}


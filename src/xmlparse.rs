//! Parser for official Bundestag plenary protocol XML (dbtplenarprotokoll DTD, WP 19+).
//!
//! Streams the document with quick-xml and extracts every `<rede>` of the
//! `<sitzungsverlauf>` and `<anlagen>` sections, split into segments by who
//! currently holds the floor (main speaker, chair, other MPs).
//! The `<vorspann>` (table of contents) and `<rednerliste>` are skipped.
#![allow(dead_code)]

use anyhow::{Context, Result, bail};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

#[derive(Debug, Clone)]
pub struct Protocol {
    pub wahlperiode: u16,
    pub session: u32,
    /// ISO date `yyyy-mm-dd`.
    pub date: String,
    pub speeches: Vec<Speech>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Speaker {
    pub id: Option<String>,
    pub titel: Option<String>,
    pub vorname: Option<String>,
    pub namenszusatz: Option<String>,
    pub nachname: Option<String>,
    pub ortszusatz: Option<String>,
    pub fraktion: Option<String>,
    pub rolle_lang: Option<String>,
    pub rolle_kurz: Option<String>,
    pub bdland: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Segment {
    pub speaker: SegmentSpeaker,
    pub paragraphs: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum SegmentSpeaker {
    Main,
    /// Chair, e.g. "Präsidentin Bärbel Bas" (without trailing colon).
    Chair(String),
    Other(Speaker),
}

#[derive(Debug, Clone)]
pub struct Speech {
    pub rede_id: String,
    pub speaker: Speaker,
    pub top_id: Option<String>,
    pub top_title: Option<String>,
    pub in_anlage: bool,
    pub segments: Vec<Segment>,
    pub comments: Vec<String>,
    pub quotes: Vec<String>,
}

impl Speech {
    /// Paragraphs spoken by the main speaker, joined with a space.
    pub fn main_text(&self) -> String {
        let mut out = String::new();
        for seg in &self.segments {
            if matches!(seg.speaker, SegmentSpeaker::Main) {
                for p in &seg.paragraphs {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(p);
                }
            }
        }
        out
    }

    /// Number of segments not spoken by the main speaker.
    pub fn n_interruptions(&self) -> usize {
        self.segments
            .iter()
            .filter(|s| !matches!(s.speaker, SegmentSpeaker::Main))
            .count()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Para,
    Comment,
    Quote,
    Chair,
    RednerP,
    Title,
}

struct Cap {
    kind: Kind,
    tag: &'static str,
    nest: u32,
    text: String,
    speaker: Option<Speaker>,
    field: Option<&'static str>,
    field_buf: String,
}

impl Cap {
    fn new(kind: Kind, tag: &'static str) -> Self {
        Cap {
            kind,
            tag,
            nest: 0,
            text: String::new(),
            speaker: None,
            field: None,
            field_buf: String::new(),
        }
    }
}

struct Top {
    id: Option<String>,
    title: Vec<String>,
    /// 0 = nothing collected, 1 = collecting, 2 = closed.
    state: u8,
}

struct Rede {
    id: String,
    main: Option<Speaker>,
    top_id: Option<String>,
    top_title: Option<String>,
    in_anlage: bool,
    segments: Vec<Segment>,
    cur_speaker: SegmentSpeaker,
    cur_seg: Option<usize>,
    comments: Vec<String>,
    quotes: Vec<String>,
}

struct State {
    skip: u32,
    in_anlagen: bool,
    top: Option<Top>,
    rede: Option<Rede>,
    caps: Vec<Cap>,
    speeches: Vec<Speech>,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{a0}')
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in s.split(is_ws).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

fn opt(s: &str) -> Option<String> {
    let n = normalize(s);
    if n.is_empty() { None } else { Some(n) }
}

fn attr(e: &BytesStart, key: &str) -> Option<String> {
    let a = e.try_get_attribute(key).ok()??;
    a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|c| c.into_owned())
}

fn field_name(n: &str) -> Option<&'static str> {
    Some(match n {
        "titel" => "titel",
        "vorname" => "vorname",
        "namenszusatz" => "namenszusatz",
        "nachname" => "nachname",
        "ortszusatz" => "ortszusatz",
        "fraktion" => "fraktion",
        "rolle_lang" => "rolle_lang",
        "rolle_kurz" => "rolle_kurz",
        "bdland" => "bdland",
        _ => return None,
    })
}

fn set_field(sp: &mut Speaker, f: &str, v: Option<String>) {
    match f {
        "titel" => sp.titel = v,
        "vorname" => sp.vorname = v,
        "namenszusatz" => sp.namenszusatz = v,
        "nachname" => sp.nachname = v,
        "ortszusatz" => sp.ortszusatz = v,
        "fraktion" => sp.fraktion = v,
        "rolle_lang" => sp.rolle_lang = v,
        "rolle_kurz" => sp.rolle_kurz = v,
        "bdland" => sp.bdland = v,
        _ => {}
    }
}

fn same_speaker(a: &Speaker, b: &Speaker) -> bool {
    match (&a.id, &b.id) {
        (Some(x), Some(y)) => x == y,
        _ => a.vorname == b.vorname && a.nachname == b.nachname && a.fraktion == b.fraktion,
    }
}

fn truncate_chars(s: String, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s,
    }
}

impl State {
    fn start(&mut self, e: &BytesStart) {
        if self.skip > 0 {
            self.skip += 1;
            return;
        }
        let name = e.name();
        let n: &str = name.as_ref();
        match n {
            "vorspann" | "rednerliste" | "seite" | "seitenbereich" | "fussnote" => self.skip = 1,
            "a" => {
                if attr(e, "typ").as_deref() == Some("druckseitennummer") {
                    self.skip = 1;
                }
            }
            "anlagen" => self.in_anlagen = true,
            "tagesordnungspunkt" => {
                self.top = Some(Top { id: attr(e, "top-id"), title: Vec::new(), state: 0 });
            }
            "rede" => {
                if self.rede.is_none() {
                    let (top_id, top_title) = match &mut self.top {
                        Some(t) => {
                            t.state = 2;
                            let title = normalize(&t.title.join(" "));
                            let title = if title.is_empty() { None } else { Some(truncate_chars(title, 500)) };
                            (t.id.clone(), title)
                        }
                        None => (None, None),
                    };
                    self.rede = Some(Rede {
                        id: attr(e, "id").unwrap_or_default(),
                        main: None,
                        top_id,
                        top_title,
                        in_anlage: self.in_anlagen,
                        segments: Vec::new(),
                        cur_speaker: SegmentSpeaker::Main,
                        cur_seg: None,
                        comments: Vec::new(),
                        quotes: Vec::new(),
                    });
                }
            }
            "top-titel" => {
                if self.rede.is_none() && self.top.is_some() && self.caps.is_empty() {
                    self.caps.push(Cap::new(Kind::Title, "top-titel"));
                }
            }
            "p" => {
                let klasse = attr(e, "klasse").unwrap_or_default();
                self.start_cap("p", &klasse);
            }
            "kommentar" => self.start_cap("kommentar", ""),
            "zitat" => self.start_cap("zitat", ""),
            "name" => {
                if self.rede.is_some() && self.caps.is_empty() {
                    self.caps.push(Cap::new(Kind::Chair, "name"));
                }
            }
            "redner" => {
                if let Some(c) = self.caps.last_mut() {
                    if c.kind == Kind::RednerP && c.speaker.is_none() {
                        c.speaker = Some(Speaker { id: attr(e, "id"), ..Default::default() });
                    }
                }
            }
            _ => {
                if let Some(f) = field_name(n) {
                    if let Some(c) = self.caps.last_mut() {
                        if c.kind == Kind::RednerP && c.speaker.is_some() {
                            c.field = Some(f);
                            c.field_buf.clear();
                        }
                    }
                }
            }
        }
    }

    fn start_cap(&mut self, tag: &'static str, klasse: &str) {
        let in_rede = self.rede.is_some();
        // Which capture kind this element would open if none is active.
        let kind = match tag {
            "p" if in_rede => Some(if klasse == "redner" { Kind::RednerP } else { Kind::Para }),
            "p" => {
                let mut k = None;
                if let Some(t) = &mut self.top {
                    if klasse.starts_with("T_") && klasse != "T_Ueberweisung" && t.state < 2 {
                        k = Some(Kind::Title);
                    } else if t.state == 1 {
                        t.state = 2;
                    }
                }
                k
            }
            "kommentar" if in_rede => Some(Kind::Comment),
            "zitat" if in_rede => Some(Kind::Quote),
            _ => None,
        };
        match self.caps.last_mut() {
            None => {
                if let Some(k) = kind {
                    self.caps.push(Cap::new(k, tag));
                }
            }
            Some(c) if c.tag == tag => c.nest += 1,
            Some(c) if c.kind == Kind::Para && (tag == "kommentar" || tag == "zitat") => {
                if let Some(k) = kind {
                    self.caps.push(Cap::new(k, tag));
                }
            }
            Some(c) => c.text.push(' '),
        }
    }

    fn end(&mut self, n: &str) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        match n {
            "p" => self.end_cap("p"),
            "kommentar" => self.end_cap("kommentar"),
            "zitat" => self.end_cap("zitat"),
            "top-titel" => self.end_cap("top-titel"),
            "name" => self.end_cap("name"),
            "redner" => {
                let sp = match self.caps.last_mut() {
                    Some(c) if c.kind == Kind::RednerP => c.speaker.take(),
                    _ => None,
                };
                if let Some(sp) = sp {
                    self.apply_redner(sp);
                }
            }
            "anlagen" => self.in_anlagen = false,
            "tagesordnungspunkt" => self.top = None,
            "rede" => self.finish_rede(),
            _ => {
                if field_name(n).is_some() {
                    if let Some(c) = self.caps.last_mut() {
                        if c.kind == Kind::RednerP {
                            if let (Some(f), Some(sp)) = (c.field.take(), c.speaker.as_mut()) {
                                set_field(sp, f, opt(&c.field_buf));
                            }
                        }
                    }
                }
            }
        }
    }

    fn end_cap(&mut self, tag: &'static str) {
        let Some(c) = self.caps.last_mut() else { return };
        if c.tag != tag {
            if tag != "name" {
                c.text.push(' ');
            }
            return;
        }
        if c.nest > 0 {
            c.nest -= 1;
            return;
        }
        let c = self.caps.pop().unwrap();
        let text = normalize(&c.text);
        match c.kind {
            Kind::Para => {
                if !text.is_empty() {
                    self.add_paragraph(text);
                }
            }
            Kind::Comment => {
                if let (Some(r), false) = (&mut self.rede, text.is_empty()) {
                    r.comments.push(text);
                }
            }
            Kind::Quote => {
                if let (Some(r), false) = (&mut self.rede, text.is_empty()) {
                    r.quotes.push(text);
                }
            }
            Kind::Chair => {
                let name = text.trim_end_matches(':').trim().to_string();
                if let Some(r) = &mut self.rede {
                    if !name.is_empty() {
                        r.cur_speaker = SegmentSpeaker::Chair(name);
                        r.cur_seg = None;
                    }
                }
            }
            Kind::Title => {
                if let (Some(t), false) = (&mut self.top, text.is_empty()) {
                    t.title.push(text);
                    t.state = 1;
                }
            }
            Kind::RednerP => {
                // "Name (Fraktion): erster Absatz" — speech text can follow the announcement
                // inside the same <p klasse="redner"> (≈ 5k cases in WP 18–20). Keep it.
                if let Some(i) = text.find(':') {
                    let rest = text[i + 1..].trim();
                    if !rest.is_empty() {
                        self.add_paragraph(rest.to_string());
                    }
                }
            }
        }
    }

    fn add_paragraph(&mut self, text: String) {
        let Some(r) = &mut self.rede else { return };
        let idx = match r.cur_seg {
            Some(i) => i,
            None => {
                r.segments.push(Segment { speaker: r.cur_speaker.clone(), paragraphs: Vec::new() });
                r.cur_seg = Some(r.segments.len() - 1);
                r.segments.len() - 1
            }
        };
        r.segments[idx].paragraphs.push(text);
    }

    fn apply_redner(&mut self, sp: Speaker) {
        let Some(r) = &mut self.rede else { return };
        r.cur_speaker = match &r.main {
            None => {
                r.main = Some(sp);
                SegmentSpeaker::Main
            }
            Some(m) if same_speaker(m, &sp) => SegmentSpeaker::Main,
            Some(_) => SegmentSpeaker::Other(sp),
        };
        r.cur_seg = None;
    }

    fn finish_rede(&mut self) {
        self.caps.clear();
        if let Some(r) = self.rede.take() {
            self.speeches.push(Speech {
                rede_id: r.id,
                speaker: r.main.unwrap_or_default(),
                top_id: r.top_id,
                top_title: r.top_title,
                in_anlage: r.in_anlage,
                segments: r.segments,
                comments: r.comments,
                quotes: r.quotes,
            });
        }
    }

    fn text(&mut self, s: &str) {
        if self.skip > 0 {
            return;
        }
        if let Some(c) = self.caps.last_mut() {
            if c.kind == Kind::RednerP {
                if c.field.is_some() {
                    c.field_buf.push_str(s);
                } else if c.speaker.is_none() {
                    // After </redner>: the visible announcement (+ possibly speech text).
                    c.text.push_str(s);
                }
            } else {
                c.text.push_str(s);
            }
        }
    }
}

fn convert_date(d: &str) -> String {
    let parts: Vec<&str> = d.trim().split('.').collect();
    if let [dd, mm, yyyy] = parts[..] {
        if let (Ok(d), Ok(m), Ok(y)) = (dd.parse::<u32>(), mm.parse::<u32>(), yyyy.parse::<u32>()) {
            return format!("{y:04}-{m:02}-{d:02}");
        }
    }
    d.trim().to_string()
}

pub fn parse(xml: &[u8]) -> Result<Protocol> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut st = State {
        skip: 0,
        in_anlagen: false,
        top: None,
        rede: None,
        caps: Vec::new(),
        speeches: Vec::new(),
    };
    let mut head: Option<(u16, u32, String)> = None;
    let mut buf = Vec::new();
    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .with_context(|| format!("XML error at byte {}", reader.buffer_position()))?;
        match ev {
            Event::Start(e) => {
                if head.is_none() && e.name().as_ref() == "dbtplenarprotokoll" {
                    head = Some((
                        attr(&e, "wahlperiode").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                        attr(&e, "sitzung-nr").and_then(|s| s.trim().parse().ok()).unwrap_or(0),
                        convert_date(&attr(&e, "sitzung-datum").unwrap_or_default()),
                    ));
                }
                st.start(&e);
            }
            Event::End(e) => st.end(e.name().as_ref()),
            Event::Text(t) => {
                let s = t.xml10_content();
                st.text(&s);
            }
            Event::CData(t) => {
                let s: String = t.xml10_content().into_owned();
                st.text(&s);
            }
            Event::GeneralRef(r) => {
                if let Ok(Some(ch)) = r.resolve_char_ref() {
                    let mut b = [0u8; 4];
                    st.text(ch.encode_utf8(&mut b));
                } else {
                    let s = match r.as_ref() {
                        "lt" => "<",
                        "gt" => ">",
                        "amp" => "&",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    };
                    st.text(s);
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    // A truncated document may leave an open rede; keep what we have.
    st.finish_rede();
    let Some((wahlperiode, session, date)) = head else {
        bail!("no <dbtplenarprotokoll> root element found");
    };
    Ok(Protocol { wahlperiode, session, date, speeches: st.speeches })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrap(verlauf: &str, anlagen: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<dbtplenarprotokoll wahlperiode="20" sitzung-nr="100" sitzung-datum="27.04.2023">
<vorspann><inhaltsverzeichnis><ivz-eintrag><ivz-eintrag-inhalt><redner id="1"><name><vorname>Vor</vorname><nachname>Spann</nachname></name></redner>Vor Spann</ivz-eintrag-inhalt>
<a href="S1" typ="druckseitennummer"><seite>12003</seite> <seitenbereich>A</seitenbereich></a></ivz-eintrag></inhaltsverzeichnis></vorspann>
<sitzungsverlauf><sitzungsbeginn><p klasse="J">Guten Morgen.</p></sitzungsbeginn>{verlauf}<sitzungsende><p>Ende</p></sitzungsende></sitzungsverlauf>
<anlagen>{anlagen}</anlagen>
<rednerliste><redner id="9"><name><vorname>Liste</vorname><nachname>Redner</nachname></name></redner></rednerliste>
</dbtplenarprotokoll>"#
        )
    }

    fn redner(id: &str, vor: &str, nach: &str, fr: &str) -> String {
        format!(
            r#"<p klasse="redner"><redner id="{id}"><name><titel>Dr.</titel><vorname>{vor}</vorname><namenszusatz></namenszusatz><nachname>{nach}</nachname><fraktion>{fr}</fraktion></name></redner>{vor} {nach} ({fr}):</p>"#
        )
    }

    #[test]
    fn normal_speech_with_top_and_date() {
        let xml = wrap(
            &format!(
                r#"<tagesordnungspunkt top-id="Tagesordnungspunkt 6">
<p klasse="J">Ich rufe auf:</p>
<p klasse="T_NaS">Erste Beratung des  Gesetzes</p>
<p klasse="T_Drs">Drucksache 20/6500</p>
<p klasse="J">Aussprache.</p>
<rede id="ID1">{}<p klasse="J_1">Liebe Kolleginnen&#160;und Kollegen,<a href="S5" typ="druckseitennummer"><seite>12005</seite><seitenbereich>B</seitenbereich></a> heute &amp; morgen</p>
<kommentar>(Beifall bei der SPD)</kommentar><p klasse="O">H<sub>2</sub>O gilt.
  Danke.</p></rede></tagesordnungspunkt>"#,
                redner("11", "Katharina", "Dröge", "BÜNDNIS 90/DIE GRÜNEN")
            ),
            "",
        );
        let p = parse(xml.as_bytes()).unwrap();
        assert_eq!((p.wahlperiode, p.session, p.date.as_str()), (20, 100, "2023-04-27"));
        assert_eq!(p.speeches.len(), 1);
        let s = &p.speeches[0];
        assert_eq!(s.rede_id, "ID1");
        assert_eq!(s.speaker.nachname.as_deref(), Some("Dröge"));
        assert_eq!(s.speaker.titel.as_deref(), Some("Dr."));
        assert_eq!(s.speaker.namenszusatz, None);
        assert_eq!(s.speaker.fraktion.as_deref(), Some("BÜNDNIS 90/DIE GRÜNEN"));
        assert_eq!(s.top_id.as_deref(), Some("Tagesordnungspunkt 6"));
        assert_eq!(s.top_title.as_deref(), Some("Erste Beratung des Gesetzes Drucksache 20/6500"));
        assert!(!s.in_anlage);
        assert_eq!(s.main_text(), "Liebe Kolleginnen und Kollegen, heute & morgen H2O gilt. Danke.");
        assert_eq!(s.comments, vec!["(Beifall bei der SPD)"]);
        assert_eq!(s.n_interruptions(), 0);
    }

    #[test]
    fn chair_interruption_and_return() {
        let xml = wrap(
            &format!(
                r#"<tagesordnungspunkt top-id="T1"><rede id="ID2">{a}<p klasse="J_1">Erster Teil.</p>
<name>Vizepräsident Dr. Foo:</name><p klasse="J">Die Zeit ist um.</p>
{a}<p klasse="J_1">Zweiter Teil.</p></rede></tagesordnungspunkt>"#,
                a = redner("11", "Anna", "Muster", "SPD")
            ),
            "",
        );
        let p = parse(xml.as_bytes()).unwrap();
        let s = &p.speeches[0];
        assert_eq!(s.segments.len(), 3);
        assert!(matches!(&s.segments[1].speaker, SegmentSpeaker::Chair(n) if n == "Vizepräsident Dr. Foo"));
        assert_eq!(s.main_text(), "Erster Teil. Zweiter Teil.");
        assert_eq!(s.n_interruptions(), 1);
    }

    #[test]
    fn zwischenfrage_other_speaker() {
        let xml = wrap(
            &format!(
                r#"<tagesordnungspunkt top-id="T1"><rede id="ID3">{a}<p klasse="J_1">Antwort vorab.</p>
{b}<p klasse="J_1">Frage?</p>{a}<p klasse="J_1">Antwort.</p></rede></tagesordnungspunkt>"#,
                a = redner("11", "Anna", "Muster", "SPD"),
                b = redner("22", "Bernd", "Frager", "AfD")
            ),
            "",
        );
        let p = parse(xml.as_bytes()).unwrap();
        let s = &p.speeches[0];
        assert_eq!(s.segments.len(), 3);
        match &s.segments[1].speaker {
            SegmentSpeaker::Other(sp) => assert_eq!(sp.nachname.as_deref(), Some("Frager")),
            _ => panic!("expected Other"),
        }
        assert_eq!(s.main_text(), "Antwort vorab. Antwort.");
        assert_eq!(s.n_interruptions(), 1);
    }

    #[test]
    fn zitat_extraction_and_vorspann_ignored() {
        let xml = wrap(
            &format!(
                r#"<rede id="ID4">{}<p klasse="J">Text.</p><zitat><p>Ein Zitat.</p></zitat><kommentar>(Heiterkeit)</kommentar></rede>"#,
                redner("11", "Anna", "Muster", "CDU/CSU")
            ),
            "",
        );
        let p = parse(xml.as_bytes()).unwrap();
        assert_eq!(p.speeches.len(), 1, "vorspann/rednerliste must not create speeches");
        let s = &p.speeches[0];
        assert_eq!(s.quotes, vec!["Ein Zitat."]);
        assert_eq!(s.comments, vec!["(Heiterkeit)"]);
        assert_eq!(s.main_text(), "Text.");
        assert_eq!(s.top_id, None);
    }

    #[test]
    fn anlage_speech() {
        let xml = wrap(
            "",
            &format!(
                r#"<anlage><anlagen-text><rede id="ID5">{}<p klasse="J">Zu Protokoll.</p></rede></anlagen-text></anlage>"#,
                redner("11", "Anna", "Muster", "FDP")
            ),
        );
        let p = parse(xml.as_bytes()).unwrap();
        assert_eq!(p.speeches.len(), 1);
        assert!(p.speeches[0].in_anlage);
        assert_eq!(p.speeches[0].main_text(), "Zu Protokoll.");
    }

    #[test]
    fn government_speaker_with_rolle() {
        let xml = wrap(
            r#"<rede id="ID6"><p klasse="redner"><redner id="999"><name><vorname>Nancy</vorname><nachname>Faeser</nachname><rolle><rolle_lang>Bundesministerin des Innern</rolle_lang><rolle_kurz>Bundesministerin</rolle_kurz></rolle></name></redner>Nancy Faeser, Bundesministerin:</p><p klasse="J_1">Guten Tag.</p></rede>"#,
            "",
        );
        let p = parse(xml.as_bytes()).unwrap();
        let sp = &p.speeches[0].speaker;
        assert_eq!(sp.fraktion, None);
        assert_eq!(sp.rolle_lang.as_deref(), Some("Bundesministerin des Innern"));
        assert_eq!(sp.rolle_kurz.as_deref(), Some("Bundesministerin"));
        assert_eq!(p.speeches[0].main_text(), "Guten Tag.");
    }

    #[test]
    fn missing_redner_and_garbage() {
        let xml = wrap(r#"<rede id="ID7"><p klasse="J">Nur Text.</p></rede>"#, "");
        let p = parse(xml.as_bytes()).unwrap();
        assert_eq!(p.speeches[0].speaker, Speaker::default());
        assert_eq!(p.speeches[0].main_text(), "Nur Text.");
        assert!(parse(b"").is_err());
        let _ = parse(b"<foo><p>");
    }

    #[test]
    #[ignore]
    fn real_files() {
        let dir = std::path::PathBuf::from(std::env::var("BTVOCAB_XML_DIR").unwrap_or_else(|_| "data/raw/xml".into()));
        for name in ["19001", "20100", "21050"] {
            let path = dir.join(format!("{name}.xml"));
            let Ok(bytes) = std::fs::read(&path) else {
                println!("{name}: missing, skipped");
                continue;
            };
            let t = std::time::Instant::now();
            let p = parse(&bytes).unwrap();
            let el = t.elapsed();
            let chars: usize = p.speeches.iter().map(|s| s.main_text().chars().count()).sum();
            let inter = p.speeches.iter().filter(|s| s.n_interruptions() > 0).count();
            let nospk = p.speeches.iter().filter(|s| s.speaker.nachname.is_none()).count();
            let anl = p.speeches.iter().filter(|s| s.in_anlage).count();
            println!(
                "{name}: WP{} S{} {} speeches={} chars={chars} with_interruptions={inter} no_speaker={nospk} anlage={anl} parse={el:?}",
                p.wahlperiode,
                p.session,
                p.date,
                p.speeches.len()
            );
            if name == "20100" {
                if let Some(s) = p.speeches.iter().find(|s| s.rede_id == "ID2010000200") {
                    let t = s.main_text();
                    let c: Vec<char> = t.chars().collect();
                    let head: String = c.iter().take(300).collect();
                    let tail: String = c[c.len().saturating_sub(200)..].iter().collect();
                    println!(
                        "ID2010000200 {:?} top={:?}\nHEAD: {head}\nTAIL: {tail}",
                        s.speaker.nachname, s.top_title
                    );
                    assert!(!t.contains("Nächste Rednerin"));
                }
            }
        }
    }

    #[test]
    fn keeps_speech_text_inline_after_announcement() {
        let xml = r#"<dbtplenarprotokoll wahlperiode="20" sitzung-nr="57" sitzung-datum="06.10.2022"><sitzungsverlauf><tagesordnungspunkt top-id="TOP 1"><rede id="ID205700100"><p klasse="redner"><redner id="1"><name><vorname>Anna</vorname><nachname>Muster</nachname><fraktion>SPD</fraktion></name></redner>Anna Muster (SPD): Wir als Koalition handeln.</p><p klasse="J">Zweiter Absatz.</p></rede></tagesordnungspunkt></sitzungsverlauf></dbtplenarprotokoll>"#;
        let p = parse(xml.as_bytes()).unwrap();
        assert_eq!(p.speeches[0].main_text(), "Wir als Koalition handeln. Zweiter Absatz.");
        // Announcement-only paragraph adds nothing.
        let xml2 = xml.replace(" Wir als Koalition handeln.", "");
        let p2 = parse(xml2.as_bytes()).unwrap();
        assert_eq!(p2.speeches[0].main_text(), "Zweiter Absatz.");
    }
}

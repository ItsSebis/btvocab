//! Plain-text protocol archives (`ppNN.zip`, WP 1–18): parse into the speech table
//! (`parse --archive`, source `bt-text`) and validate the segmenter against the WP 18 XML
//! (`validate-text`).
//!
//! Incremental parsing: table `archive` stores the fingerprint of each parsed WP zip; an
//! unchanged zip is skipped unless `--force`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use rusqlite::{Connection, params};

use crate::dip::fingerprint;
use crate::oldtext::{self, TextStats};
use crate::xmlparse::{self, Protocol, Speech};
use crate::zenodo::{infer_parties, normalize_role, role_kind};

pub const SOURCE: &str = "bt-text";
/// First WP with official XML; text speeches of this WP and later are not stored by default.
pub const FIRST_XML_WP: u16 = 18;

pub fn archive_path(data_dir: &Path, wp: u16) -> PathBuf {
    data_dir.join(format!("raw/archive/pp{wp:02}.zip"))
}

/// All session documents of an archive: (entry name, document).
pub fn read_archive(bytes: &[u8]) -> Result<Vec<(String, oldtext::ArchiveDoc)>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("reading zip")?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        let name = e.name()?.to_string();
        if !name.ends_with(".xml") {
            continue;
        }
        let mut buf = Vec::new();
        e.read_to_end(&mut buf)?;
        let s = String::from_utf8_lossy(&buf);
        if let Some(doc) = oldtext::read_archive_doc(&s) {
            out.push((name, doc));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

pub struct ParsedArchive {
    pub protocols: Vec<Protocol>,
    pub stats: TextStats,
    pub failed: Vec<String>,
    /// Sessions already parsed from an earlier file of the archive (skipped).
    pub duplicates: Vec<String>,
}

/// Parse all sessions of one WP archive (in parallel).
pub fn parse_archive(wp: u16, bytes: &[u8]) -> Result<ParsedArchive> {
    let docs = read_archive(bytes)?;
    let res: Vec<_> = docs
        .par_iter()
        .map(|(name, d)| {
            let w = if d.wahlperiode > 0 { d.wahlperiode } else { wp };
            (name, oldtext::parse_text_protocol_stats(w, &d.text, &d.nr, &d.date))
        })
        .collect();
    let mut out =
        ParsedArchive { protocols: Vec::new(), stats: TextStats::default(), failed: Vec::new(), duplicates: Vec::new() };
    // Some archives hold the same (double) session in two files (e.g. 03097.xml and 03098.xml
    // both contain "97. und 98. Sitzung"): keep the first file's copy.
    let mut seen = std::collections::HashSet::new();
    for (name, r) in res {
        match r {
            Ok((ps, st)) => {
                out.stats.merge(&st);
                let sessions: std::collections::HashSet<u32> = ps.iter().map(|p| p.session).collect();
                for p in ps {
                    if seen.contains(&p.session) {
                        out.duplicates.push(format!("{name}: session {}", p.session));
                    } else {
                        out.protocols.push(p);
                    }
                }
                seen.extend(sessions);
            }
            Err(e) => out.failed.push(format!("{name}: {e:#}")),
        }
    }
    Ok(out)
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn speaker_name(sp: &xmlparse::Speaker) -> Option<String> {
    let parts: Vec<&str> =
        [&sp.titel, &sp.vorname, &sp.namenszusatz, &sp.nachname].into_iter().filter_map(opt).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn speech_role(sp: &Speech) -> Option<String> {
    opt(&sp.speaker.rolle_lang)
        .map(normalize_role)
        .or_else(|| opt(&sp.speaker.bdland).map(|l| format!("Mitglied des Bundesrates ({l})")))
}

pub struct StoreStats {
    pub archives: usize,
    pub skipped: usize,
    pub sessions: usize,
    pub speeches: usize,
    pub per_wp: Vec<(u16, usize, usize)>,
}

/// `parse --archive`: parse the text archives of the given WPs into the speech table.
pub fn store_archives(
    conn: &mut Connection,
    data_dir: &Path,
    wps: &[u16],
    force: bool,
    include_overlap: bool,
) -> Result<StoreStats> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS archive (
            wahlperiode INTEGER PRIMARY KEY,
            path        TEXT NOT NULL,
            hash        TEXT NOT NULL,      -- fingerprint of the zip at last successful parse
            sessions    INTEGER NOT NULL,
            speeches    INTEGER NOT NULL,
            parsed_at   TEXT NOT NULL
        );",
    )?;
    let mut st = StoreStats { archives: 0, skipped: 0, sessions: 0, speeches: 0, per_wp: Vec::new() };
    // Speaker ids from the MdB-Stammdaten (optional; `fetch --stammdaten`).
    let sd_path = crate::stammdaten::path(data_dir);
    let sd_fp = std::fs::read(&sd_path).map(|b| fingerprint(&b)).unwrap_or_else(|_| "none".into());
    let index = crate::stammdaten::load(data_dir)?;
    match &index {
        Some(ix) => store_mdb_fraktionen(conn, ix)?,
        None => eprintln!(
            "no {}: text speeches get no speaker ids (run `fetch --stammdaten`)",
            sd_path.display()
        ),
    }
    for &wp in wps {
        if wp >= FIRST_XML_WP && !include_overlap {
            eprintln!("WP {wp}: has official XML (use `parse`); skipped (pass --include-overlap to store text speeches too)");
            continue;
        }
        let path = archive_path(data_dir, wp);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("WP {wp}: {}: {e} (run `fetch --archive --wahlperiode {wp}`)", path.display());
                continue;
            }
        };
        st.archives += 1;
        // Re-parse when the segmenter or the Stammdaten changed, too.
        let fp = format!("{}+seg{}+sd{sd_fp}", fingerprint(&bytes), oldtext::SEGMENTER_VERSION);
        let old: Option<String> = conn
            .query_row("SELECT hash FROM archive WHERE wahlperiode = ?1", [wp], |r| r.get(0))
            .ok();
        if !force && old.as_deref() == Some(fp.as_str()) {
            eprintln!("WP {wp}: unchanged, skipped");
            st.skipped += 1;
            continue;
        }
        let t = Instant::now();
        let pa = parse_archive(wp, &bytes)?;
        if !pa.duplicates.is_empty() {
            eprintln!("  WP {wp}: {} sessions found twice, kept the first copy: {}", pa.duplicates.len(), pa.duplicates.join(", "));
        }
        for f in &pa.failed {

            eprintln!("  WP {wp}: {f}");
        }
        let n_unknown: usize = pa.stats.unknown_parties.values().sum();
        if n_unknown > 0 {
            let mut v: Vec<_> = pa.stats.unknown_parties.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            let top: Vec<String> = v.iter().take(8).map(|(k, n)| format!("{k:?}×{n}")).collect();
            eprintln!("  WP {wp}: {n_unknown} heads with unknown party labels: {}", top.join(", "));
        }
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM speech WHERE source = ?1 AND wahlperiode = ?2", params![SOURCE, wp])?;
        let mut n_speeches = 0;
        {
            let mut ins = tx.prepare(
                "INSERT INTO speech (id, rede_id, source, wahlperiode, session, date, speaker_id,
                    speaker_name, fraktion, party, role, role_kind, chair_suspect, top_id, top_title, text)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?14, ?7, ?8, ?8, ?9, ?10, 0, ?11, ?12, ?13)",
            )?;
            let mut ins_c = tx.prepare("INSERT INTO comment (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;
            let mut ins_q = tx.prepare("INSERT INTO quote (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;
            let mut seen = std::collections::HashSet::new();
            for p in &pa.protocols {
                for sp in &p.speeches {
                    let mut sid = format!("txt:{}", sp.rede_id);
                    // Duplicate session documents in an archive: keep both, suffix the 2nd.
                    let mut n = 1;
                    while !seen.insert(sid.clone()) {
                        n += 1;
                        sid = format!("txt:{}#{n}", sp.rede_id);
                    }
                    let role = speech_role(sp);
                    let speaker_id = index.as_ref().and_then(|ix| resolve_speaker(ix, p.wahlperiode, sp, role.as_deref()));
                    ins.execute(params![
                        sid,
                        sp.rede_id,
                        SOURCE,
                        p.wahlperiode,
                        p.session,
                        p.date,
                        speaker_name(&sp.speaker),
                        opt(&sp.speaker.fraktion),
                        role,
                        role.as_deref().map(role_kind),
                        sp.top_id,
                        sp.top_title,
                        sp.main_text(),
                        speaker_id,
                    ])?;
                    for (i, c) in sp.comments.iter().enumerate() {
                        ins_c.execute(params![sid, i as i64, c])?;
                    }
                    for (i, q) in sp.quotes.iter().enumerate() {
                        ins_q.execute(params![sid, i as i64, q])?;
                    }
                    n_speeches += 1;
                }
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO archive (wahlperiode, path, hash, sessions, speeches, parsed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                wp,
                format!("raw/archive/pp{wp:02}.zip"),
                fp,
                pa.protocols.len() as i64,
                n_speeches as i64,
                crate::fetch::now_iso()
            ],
        )?;
        tx.commit()?;
        eprintln!(
            "WP {wp}: {} sessions, {n_speeches} speeches ({} failed files) in {:.1}s",
            pa.protocols.len(),
            pa.failed.len(),
            t.elapsed().as_secs_f64()
        );
        st.sessions += pa.protocols.len();
        st.speeches += n_speeches;
        st.per_wp.push((wp, pa.protocols.len(), n_speeches));
    }
    let tx = conn.transaction()?;
    infer_parties(&tx)?;
    tx.commit()?;
    Ok(st)
}

/// MdB id of a text speech's speaker, for MPs and government members who are MPs (ministers,
/// parliamentary state secretaries); never for Bundesrat members, civil-servant state
/// secretaries or guests (their surnames would match unrelated MdBs).
fn resolve_speaker(ix: &crate::stammdaten::Index, wp: u16, sp: &Speech, role: Option<&str>) -> Option<String> {
    let s = &sp.speaker;
    if opt(&s.bdland).is_some() {
        return None;
    }
    let party = opt(&s.fraktion);
    let eligible = party.is_some()
        || match role {
            None => true,
            Some(r) => role_kind(r) == "regierung" && !r.starts_with("Staatssekretär"),
        };
    if !eligible {
        return None;
    }
    let q = crate::stammdaten::Query {
        wp,
        nachname: opt(&s.nachname)?,
        vorname: opt(&s.vorname),
        ortszusatz: opt(&s.ortszusatz),
        party,
    };
    ix.resolve(&q).map(str::to_string)
}

/// Table `mdb_fraktion` (id, WP, Fraktion label) from the Stammdaten, used by party inference
/// for speakers without a party in the head (government members).
fn store_mdb_fraktionen(conn: &mut Connection, ix: &crate::stammdaten::Index) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute_batch(crate::zenodo::MDB_FRAKTION_SCHEMA)?;
    tx.execute("DELETE FROM mdb_fraktion", [])?;
    {
        let mut ins = tx.prepare("INSERT OR IGNORE INTO mdb_fraktion (id, wahlperiode, seq, fraktion) VALUES (?1, ?2, ?3, ?4)")?;
        for m in &ix.mdbs {
            for w in &m.wps {
                for (k, f) in w.fraktionen.iter().enumerate() {
                    ins.execute(params![m.id, w.wp, k as i64, f])?;
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Validation against the XML of the same session


/// Alignment key: lowercase surname, letters only.
fn name_key(s: Option<&str>) -> String {
    // XML nachname sometimes includes the particle ("de Maizière"); heads give the last word.
    // Spelling of non-German letters differs between sources ("Dağdelen"/"Dagdelen").
    let last = s.unwrap_or("").split_whitespace().last().unwrap_or("");
    last.chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'å' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => 'e',
            'ğ' => 'g',
            'ì' | 'í' | 'î' | 'ï' | 'ı' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ø' => 'o',
            'ř' => 'r',
            'ś' | 'š' | 'ş' => 's',
            'ù' | 'ú' | 'û' | 'ů' => 'u',
            'ý' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        })
        .collect()
}

/// Longest common subsequence alignment; returns matched index pairs (a, b).
pub fn align(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![0u32; (n + 1) * (m + 1)];
    let w = m + 1;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * w + j] = if a[i] == b[j] {
                dp[(i + 1) * w + j + 1] + 1
            } else {
                dp[(i + 1) * w + j].max(dp[i * w + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * w + j] >= dp[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn n_words(s: &str) -> usize {
    s.split_whitespace().count()
}

fn is_chair_speech(s: &Speech) -> bool {
    opt(&s.speaker.rolle_lang).is_some_and(|r| role_kind(&normalize_role(r)) == "chair")
}

/// Document order of an XML protocol: `<rede>` elements and "loose" speaker heads outside any
/// `<rede>` (early WP 18 files keep Fragestunde/Befragung turns unstructured). Loose turns are
/// not speeches in the XML, so text speeches aligned to them are excluded from the comparison.
#[derive(Debug, Clone, PartialEq)]
enum XEntry {
    Rede,
    Loose(String),
}

fn xml_entries(xml: &[u8]) -> Vec<XEntry> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(xml);
    rd.config_mut().expand_empty_elements = true;
    let (mut in_rede, mut skip) = (0u32, 0u32);
    let (mut in_p, mut in_nach) = (false, false);
    let mut nach = String::new();
    let mut out = Vec::new();
    let mut buf = Vec::new();
    loop {
        match rd.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                "vorspann" | "rednerliste" => skip += 1,
                "rede" if skip == 0 => {
                    if in_rede == 0 {
                        out.push(XEntry::Rede);
                    }
                    in_rede += 1;
                }
                "p" if skip == 0 && in_rede == 0 => {
                    let k = e.try_get_attribute("klasse").ok().flatten().map(|a| a.value.into_owned());
                    if k.as_deref() == Some("redner") {
                        in_p = true;
                        nach.clear();
                    }
                }
                "nachname" if in_p => in_nach = true,
                _ => {}
            },
            Ok(Event::End(e)) => match e.name().as_ref() {
                "vorspann" | "rednerliste" => skip = skip.saturating_sub(1),
                "rede" if skip == 0 => in_rede = in_rede.saturating_sub(1),
                "p" if in_p => {
                    in_p = false;
                    out.push(XEntry::Loose(name_key(Some(&nach))));
                }
                "nachname" => in_nach = false,
                _ => {}
            },
            Ok(Event::Text(t)) if in_nach => nach.push_str(&t.xml10_content()),
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// A unit of comparison: a whole speech, or (turn level) one speaker's run inside a speech.
#[derive(Debug, Clone)]
struct Unit<'a> {
    key: String,
    words: usize,
    party: Option<&'a str>,
    id: &'a str,
    text: &'a str,
    /// XML turn outside `<rede>`: not a speech in the ground truth.
    loose: bool,
}

/// Turn-level units: consecutive main-speaker segments (across chair remarks) form one unit,
/// every other speaker's segment its own. Independent of whether a source keeps
/// Zwischenfragen inside the speech (most WP 18 XML) or as separate speeches (some sessions).
fn turn_units<'a>(s: &'a Speech, party: Option<&'a str>) -> Vec<Unit<'a>> {
    let mut out: Vec<Unit> = Vec::new();
    let mut in_main = false;
    for seg in &s.segments {
        let w: usize = seg.paragraphs.iter().map(|p| n_words(p)).sum();
        let text = seg.paragraphs.first().map(String::as_str).unwrap_or("");
        match &seg.speaker {
            xmlparse::SegmentSpeaker::Main => {
                if in_main {
                    out.last_mut().unwrap().words += w;
                } else {
                    out.push(Unit {
                        key: name_key(s.speaker.nachname.as_deref()),
                        words: w,
                        party,
                        id: &s.rede_id,
                        text,
                        loose: false,
                    });
                    in_main = true;
                }
            }
            xmlparse::SegmentSpeaker::Chair(_) => {}
            xmlparse::SegmentSpeaker::Other(o) => {
                out.push(Unit {
                    key: name_key(o.nachname.as_deref()),
                    words: w,
                    party: o.fraktion.as_deref(),
                    id: &s.rede_id,
                    text,
                    loose: false,
                });
                in_main = false;
            }
        }
    }
    out
}

#[derive(Default, Clone)]
struct Score {
    n_xml: usize,
    n_txt: usize,
    matched: usize,
    /// Text units aligned to loose XML turns (excluded).
    skipped: usize,
    ratios: Vec<f64>,
    words_xml: usize,
    words_txt: usize,
    party_eq: usize,
    party_n: usize,
    party_missing: usize,
    /// All words of compared units (matched or not).
    all_words_xml: usize,
    all_words_txt: usize,
}

impl Score {
    fn add(&mut self, o: &Score) {
        self.n_xml += o.n_xml;
        self.n_txt += o.n_txt;
        self.matched += o.matched;
        self.skipped += o.skipped;
        self.ratios.extend_from_slice(&o.ratios);
        self.words_xml += o.words_xml;
        self.words_txt += o.words_txt;
        self.party_eq += o.party_eq;
        self.party_n += o.party_n;
        self.party_missing += o.party_missing;
        self.all_words_xml += o.all_words_xml;
        self.all_words_txt += o.all_words_txt;
    }
    /// The XML lacks a substantial part of the debate (missing speeches, not segmentation).
    fn xml_incomplete(&self) -> bool {
        (self.all_words_xml as f64) < 0.85 * self.all_words_txt as f64
    }
    fn recall(&self) -> f64 {
        self.matched as f64 / self.n_xml.max(1) as f64
    }
    fn precision(&self) -> f64 {
        self.matched as f64 / self.n_txt.max(1) as f64
    }
}

fn score(x: &[Unit], t: &[Unit], examples: Option<&mut Vec<String>>) -> Score {
    let xk: Vec<String> = x.iter().map(|u| u.key.clone()).collect();
    let tk: Vec<String> = t.iter().map(|u| u.key.clone()).collect();
    let all = align(&xk, &tk);
    let mut s = Score::default();
    s.skipped = all.iter().filter(|p| x[p.0].loose).count();
    s.n_xml = x.iter().filter(|u| !u.loose).count();
    s.n_txt = t.len() - s.skipped;
    s.all_words_xml = x.iter().map(|u| u.words).sum();
    let loose_t: std::collections::HashSet<usize> = all.iter().filter(|p| x[p.0].loose).map(|p| p.1).collect();
    s.all_words_txt = t.iter().enumerate().filter(|(j, _)| !loose_t.contains(j)).map(|(_, u)| u.words).sum();
    let mut ex = Vec::new();
    for &(i, j) in all.iter().filter(|p| !x[p.0].loose) {
        s.matched += 1;
        let (wx, wt) = (x[i].words, t[j].words);
        s.words_xml += wx;
        s.words_txt += wt;
        if wx >= 20 {
            let r = wt as f64 / wx as f64;
            s.ratios.push(r);
            if !(0.9..=1.1).contains(&r) {
                ex.push(format!("  ratio {r:.2} {} ({wx} xml / {wt} txt words) xml={} txt={}", tk[j], x[i].id, t[j].id));
            }
        }
        let xp = x[i].party.and_then(|f| crate::comments::canonical_party(&f.replace("BÜNDNIS90", "BÜNDNIS 90")));
        if let Some(p) = xp {
            s.party_n += 1;
            match t[j].party {
                Some(q) if q == p => s.party_eq += 1,
                None => s.party_missing += 1,
                Some(q) => ex.push(format!("  party {} xml={p} txt={q} txt={}", tk[j], t[j].id)),
            }
        }
    }
    if let Some(out) = examples {
        let mx: std::collections::HashSet<usize> = all.iter().map(|p| p.0).collect();
        let mt: std::collections::HashSet<usize> = all.iter().map(|p| p.1).collect();
        for (i, u) in x.iter().enumerate().filter(|(i, u)| !mx.contains(i) && !u.loose) {
            let prev = (0..i).rev().find(|k| mx.contains(k)).map(|k| xk[k].as_str()).unwrap_or("-");
            ex.push(format!("  missed {} [{}] {} words, after {prev}: {:.80}", u.key, u.id, u.words, u.text));
        }
        for (j, u) in t.iter().enumerate().filter(|(j, _)| !mt.contains(j)) {
            let prev = (0..j).rev().find(|k| mt.contains(k)).map(|k| tk[k].as_str()).unwrap_or("-");
            ex.push(format!("  extra  {} [{}] {} words, after {prev}: {:.80}", u.key, u.id, u.words, u.text));
        }
        out.extend(ex);
    }
    s
}

#[derive(Default)]
struct SessionResult {
    session: u32,
    speech: Score,
    turn: Score,
    annex: Score,
    examples: Vec<String>,
}

fn compare(session: u32, xml: &[Speech], entries: &[XEntry], txt: &[Speech], verbose: bool) -> SessionResult {
    let mut r = SessionResult { session, ..Default::default() };
    // XML speeches in id order (= chronological; a few files misplace a speech), loose turns
    // stay at their document position. Fall back to plain speeches if the scan disagrees.
    let mut sorted: Vec<&Speech> = xml.iter().collect();
    sorted.sort_by(|a, b| (a.in_anlage, a.rede_id.len(), &a.rede_id).cmp(&(b.in_anlage, b.rede_id.len(), &b.rede_id)));
    let fallback: Vec<XEntry>;
    let entries = if entries.iter().filter(|e| **e == XEntry::Rede).count() == xml.len() {
        entries
    } else {
        fallback = vec![XEntry::Rede; xml.len()];
        &fallback
    };
    let mut xs: Vec<Option<&Speech>> = Vec::new(); // None = loose turn
    let mut loose_keys = Vec::new();
    let mut k = 0;
    for e in entries {
        match e {
            XEntry::Rede => {
                xs.push(Some(sorted[k]));
                k += 1;
            }
            XEntry::Loose(key) => {
                xs.push(None);
                loose_keys.push(key.clone());
            }
        }
    }
    let loose_unit = |key: &str| Unit { key: key.to_string(), words: 0, party: None, id: "", text: "", loose: true };
    let txt_plenary: Vec<&Speech> = txt.iter().filter(|s| !s.in_anlage).collect();
    let mut ex = Vec::new();

    // Speech level.
    let mut li = 0;
    let mut x_units = Vec::new();
    for s in &xs {
        match s {
            Some(s) if !s.in_anlage && !is_chair_speech(s) => x_units.push(Unit {
                key: name_key(s.speaker.nachname.as_deref()),
                words: n_words(&s.main_text()),
                party: s.speaker.fraktion.as_deref(),
                id: &s.rede_id,
                text: s.segments.first().and_then(|g| g.paragraphs.first()).map(String::as_str).unwrap_or(""),
                loose: false,
            }),
            Some(_) => {}
            None => {
                x_units.push(loose_unit(&loose_keys[li]));
                li += 1;
            }
        }
    }
    let t_units: Vec<Unit> = txt_plenary
        .iter()
        .map(|s| Unit {
            key: name_key(s.speaker.nachname.as_deref()),
            words: n_words(&s.main_text()),
            party: s.speaker.fraktion.as_deref(),
            id: &s.rede_id,
            text: s.segments.first().and_then(|g| g.paragraphs.first()).map(String::as_str).unwrap_or(""),
            loose: false,
        })
        .collect();
    r.speech = score(&x_units, &t_units, verbose.then_some(&mut ex));
    if verbose {
        r.examples.push("  [speech level]".into());
        r.examples.append(&mut ex);
    }

    // Turn level.
    let mut li = 0;
    let mut x_turns = Vec::new();
    for s in &xs {
        match s {
            Some(s) if !s.in_anlage && !is_chair_speech(s) => {
                x_turns.extend(turn_units(s, s.speaker.fraktion.as_deref()));
            }
            Some(_) => {}
            None => {
                x_turns.push(loose_unit(&loose_keys[li]));
                li += 1;
            }
        }
    }
    let t_turns: Vec<Unit> =
        txt_plenary.iter().flat_map(|s| turn_units(s, s.speaker.fraktion.as_deref())).collect();
    r.turn = score(&x_turns, &t_turns, None);

    // Annex speeches.
    let xa: Vec<Unit> = sorted
        .iter()
        .filter(|s| s.in_anlage)
        .map(|s| Unit {
            key: name_key(s.speaker.nachname.as_deref()),
            words: n_words(&s.main_text()),
            party: s.speaker.fraktion.as_deref(),
            id: &s.rede_id,
            text: "",
            loose: false,
        })
        .collect();
    let ta: Vec<Unit> = txt
        .iter()
        .filter(|s| s.in_anlage)
        .map(|s| Unit {
            key: name_key(s.speaker.nachname.as_deref()),
            words: n_words(&s.main_text()),
            party: s.speaker.fraktion.as_deref(),
            id: &s.rede_id,
            text: s.segments.first().and_then(|g| g.paragraphs.first()).map(String::as_str).unwrap_or(""),
            loose: false,
        })
        .collect();
    r.annex = score(&xa, &ta, verbose.then_some(&mut ex));
    if verbose && !ex.is_empty() {
        r.examples.push("  [annex]".into());
        r.examples.append(&mut ex);
    }
    r
}

fn speech_line(s: &Speech) -> String {
    let segs: Vec<String> = s
        .segments
        .iter()
        .map(|g| match &g.speaker {
            xmlparse::SegmentSpeaker::Main => {
                format!("M{}", g.paragraphs.iter().map(|p| n_words(p)).sum::<usize>())
            }
            xmlparse::SegmentSpeaker::Chair(_) => "C".to_string(),
            xmlparse::SegmentSpeaker::Other(o) => format!("O:{}", o.nachname.as_deref().unwrap_or("?")),
        })
        .collect();
    format!(
        "{} {}{} [{}] {:?} {}",
        s.rede_id,
        if s.in_anlage { "A " } else { "" },
        s.speaker.nachname.as_deref().unwrap_or("?"),
        s.speaker.fraktion.as_deref().or(s.speaker.rolle_lang.as_deref()).unwrap_or(""),
        s.top_id.as_deref().unwrap_or("-"),
        segs.join(" ")
    )
}

fn dump(xml: &[Speech], txt: &[Speech]) {
    let n = xml.len().max(txt.len());
    for i in 0..n {
        println!(
            "{:<70} | {}",
            xml.get(i).map(speech_line).unwrap_or_default().chars().take(70).collect::<String>(),
            txt.get(i).map(speech_line).unwrap_or_default()
        );
    }
}

fn quantile(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let pos = q * (v.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
}

pub struct ValidateOptions {
    pub sessions: Option<Vec<u32>>,
    pub verbose: bool,
    /// Print the segmented speeches of both sources side by side (debugging).
    pub dump: bool,
    /// Print the full text of these speech ids (XML `ID…` or text `T…`).
    pub show: Vec<String>,
    pub worst: usize,
}

fn print_score(label: &str, s: &Score, sessions: &[(u32, Score)]) {
    println!(
        "{label}: xml {}, text {}, matched {} → recall {:.4}, precision {:.4}",
        s.n_xml,
        s.n_txt,
        s.matched,
        s.recall(),
        s.precision()
    );
    let sessions: Vec<&(u32, Score)> = sessions.iter().filter(|s| s.1.n_xml > 0).collect();
    let min_rec = sessions.iter().min_by(|a, b| a.1.recall().total_cmp(&b.1.recall()));
    let min_prec = sessions.iter().min_by(|a, b| a.1.precision().total_cmp(&b.1.precision()));
    if let (Some(a), Some(b)) = (min_rec, min_prec) {
        println!(
            "  per-session minimum: recall {:.3} (session {}), precision {:.3} (session {})",
            a.1.recall(),
            a.0,
            b.1.precision(),
            b.0
        );
    }
    let mut ratios = s.ratios.clone();
    ratios.sort_by(f64::total_cmp);
    println!(
        "  word ratio text/xml of matched (≥20 xml words, n={}): median {:.4}, q10 {:.4}, q90 {:.4}; total {:.4}",
        ratios.len(),
        quantile(&ratios, 0.5),
        quantile(&ratios, 0.1),
        quantile(&ratios, 0.9),
        s.words_txt as f64 / s.words_xml.max(1) as f64
    );
    println!(
        "  party agreement on matched units with XML Fraktion: {}/{} = {:.4}; {:.4} where the text head has a party ({} government/Bundesrat heads without one)",
        s.party_eq,
        s.party_n,
        s.party_eq as f64 / s.party_n.max(1) as f64,
        s.party_eq as f64 / (s.party_n - s.party_missing).max(1) as f64,
        s.party_missing
    );
}

fn toc_party(p: &str) -> &str {
    if matches!(p, "CDU" | "CSU") { "CDU/CSU" } else { p }
}

/// MPs (surname key, party) taking turns in the parsed speeches: main speakers and (with
/// `others`) Zwischenfragen.
fn parsed_mps(p: &Protocol, others: bool) -> std::collections::HashSet<(String, String)> {
    let mut out = std::collections::HashSet::new();
    for s in &p.speeches {
        if !others {
            if let Some(f) = opt(&s.speaker.fraktion) {
                out.insert((name_key(opt(&s.speaker.nachname)), toc_party(f).to_string()));
            }
            continue;
        }
        let sps = std::iter::once(&s.speaker).chain(s.segments.iter().filter_map(|g| match &g.speaker {
            xmlparse::SegmentSpeaker::Other(o) => Some(o),
            _ => None,
        }));
        for sp in sps {
            if let Some(f) = opt(&sp.fraktion) {
                out.insert((name_key(opt(&sp.nachname)), toc_party(f).to_string()));
            }
        }
    }
    out
}

struct TocResult {
    name: String,
    session: u32,
    toc: usize,
    found: usize,
    parsed: usize,
    in_toc: usize,
    speeches: usize,
    words: usize,
    missed: Vec<(String, String)>,
}

impl TocResult {
    fn recall(&self) -> f64 {
        self.found as f64 / self.toc.max(1) as f64
    }
}

/// `validate-text` for WPs without XML: ToC cross-check. Recall proxy = share of the MPs listed
/// in a session's table of contents that occur as turn heads; precision proxy = share of parsed
/// MP heads listed in the ToC (the ToC omits some short turns, so this is a lower bound).
fn validate_toc(wp: u16, docs: &[(String, oldtext::ArchiveDoc)], o: &ValidateOptions) -> Result<()> {
    let t0 = Instant::now();
    let results: Vec<Result<(Vec<TocResult>, TextStats)>> = docs
        .par_iter()
        .map(|(name, d)| {
            let (ps, st) =
                oldtext::parse_text_protocol_stats(wp, &d.text, &d.nr, &d.date).with_context(|| name.clone())?;
            if o.dump {
                let mut s = format!("== {name}\n");
                for sp in ps.iter().flat_map(|p| &p.speeches) {
                    s.push_str(&speech_line(sp));
                    s.push('\n');
                }
                print!("{s}");
            }
            for sp in ps.iter().flat_map(|p| &p.speeches).filter(|s| o.show.contains(&s.rede_id)) {
                println!("== {}\n{}\n-- comments: {:?}\n", speech_line(sp), sp.main_text(), sp.comments);
            }
            // Per file: a file with two sessions has one joint ToC.
            let toc: std::collections::HashSet<(String, String)> = st
                .toc
                .iter()
                .flat_map(|(_, v)| v.iter().map(|(n, pa)| (name_key(Some(n)), toc_party(pa).to_string())))
                .collect();
            let all: std::collections::HashSet<_> = ps.iter().flat_map(|p| parsed_mps(p, true)).collect();
            let main: std::collections::HashSet<_> = ps.iter().flat_map(|p| parsed_mps(p, false)).collect();
            let missed: Vec<_> = toc.iter().filter(|k| !all.contains(*k)).cloned().collect();
            if o.verbose && toc.len() >= 3 {
                let extra: Vec<_> = main.iter().filter(|k| !toc.contains(*k)).collect();
                if !extra.is_empty() {
                    println!("{name}: main speakers not in ToC: {extra:?}");
                }
            }
            let out = vec![TocResult {
                name: name.clone(),
                session: ps.first().map(|p| p.session).unwrap_or(0),
                toc: toc.len(),
                found: toc.len() - missed.len(),
                parsed: main.len(),
                in_toc: main.iter().filter(|k| toc.contains(*k)).count(),
                speeches: ps.iter().map(|p| p.speeches.len()).sum(),
                words: ps.iter().flat_map(|p| &p.speeches).map(|s| n_words(&s.main_text())).sum(),
                missed,
            }];
            Ok((out, st))
        })
        .collect();
    let mut rs = Vec::new();
    let mut stats = TextStats::default();
    let mut failed = 0;
    for r in results {
        match r {
            Ok((r, st)) => {
                stats.merge(&st);
                rs.extend(r);
            }
            Err(e) => {
                failed += 1;
                eprintln!("failed: {e:#}")
            }
        }
    }
    rs.sort_by_key(|r| r.session);
    let sum = |f: fn(&TocResult) -> usize| rs.iter().map(f).sum::<usize>();
    let (toc, found, parsed, in_toc) = (sum(|r| r.toc), sum(|r| r.found), sum(|r| r.parsed), sum(|r| r.in_toc));
    let with_toc: Vec<&TocResult> = rs.iter().filter(|r| r.toc >= 3).collect();
    let mut rec: Vec<f64> = with_toc.iter().map(|r| r.recall()).collect();
    rec.sort_by(f64::total_cmp);
    let mut prec: Vec<f64> =
        with_toc.iter().filter(|r| r.parsed > 0).map(|r| r.in_toc as f64 / r.parsed as f64).collect();
    prec.sort_by(f64::total_cmp);
    println!(
        "WP {wp}: {} files ({failed} failed), {} parsed, {} speeches, in {:.2}s",
        docs.len(),
        rs.len(),
        sum(|r| r.speeches),
        t0.elapsed().as_secs_f64()
    );
    println!(
        "ToC cross-check (files with >= 3 ToC MPs: {}): recall {:.4} (file median {:.3}, q10 {:.3}); precision proxy (main speakers in ToC) {:.4} (median {:.3})",
        with_toc.len(),
        found as f64 / toc.max(1) as f64,
        quantile(&rec, 0.5),
        quantile(&rec, 0.1),
        in_toc as f64 / parsed.max(1) as f64,
        quantile(&prec, 0.5),
    );
    let mut sp: Vec<f64> = rs.iter().map(|r| r.speeches as f64).collect();
    sp.sort_by(f64::total_cmp);
    let mut wd: Vec<f64> = rs.iter().map(|r| r.words as f64).collect();
    wd.sort_by(f64::total_cmp);
    println!(
        "speeches/file median {:.0} (q10 {:.0}, q90 {:.0}); words/file median {:.0} (q10 {:.0}, q90 {:.0}); files without speeches: {}",
        quantile(&sp, 0.5),
        quantile(&sp, 0.1),
        quantile(&sp, 0.9),
        quantile(&wd, 0.5),
        quantile(&wd, 0.1),
        quantile(&wd, 0.9),
        rs.iter().filter(|r| r.speeches == 0).count()
    );
    println!("missing Beginn: {}, missing Schluss: {}", stats.missing_beginn, stats.missing_schluss);
    if !stats.unknown_parties.is_empty() {
        let mut v: Vec<_> = stats.unknown_parties.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1));
        println!("unknown party labels in heads: {:?}", &v[..v.len().min(25)]);
    }
    let mut worst = with_toc.clone();
    worst.sort_by(|a, b| a.recall().total_cmp(&b.recall()));
    println!("worst files by ToC recall (found/toc, parsed main MPs, speeches):");
    for r in worst.iter().take(o.worst) {
        println!(
            "  {} (session {}): {}/{}  {}  {}  missed {:?}",
            r.name,
            r.session,
            r.found,
            r.toc,
            r.parsed,
            r.speeches,
            &r.missed[..r.missed.len().min(6)]
        );
    }
    if o.verbose {
        let mut missed: std::collections::BTreeMap<String, usize> = Default::default();
        for r in &rs {
            for (n, p) in &r.missed {
                *missed.entry(format!("{n} ({p})")).or_default() += 1;
            }
        }
        let mut v: Vec<_> = missed.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        println!("most often missed ToC MPs: {:?}", &v[..v.len().min(40)]);
    }
    Ok(())
}

/// `validate-text`: parse the text archive of a WP that also has XML and compare per session.
/// For WPs without XML: ToC cross-check (`validate_toc`).
pub fn validate(data_dir: &Path, wp: u16, o: &ValidateOptions) -> Result<()> {
    let path = archive_path(data_dir, wp);
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let t0 = Instant::now();
    let docs = read_archive(&bytes)?;
    let docs: Vec<_> = docs
        .into_iter()
        .filter(|(name, _)| {
            o.sessions.as_ref().is_none_or(|ss| {
                let n = name.trim_end_matches(".xml").get(2..).and_then(|n| n.parse::<u32>().ok());
                n.is_some_and(|n| ss.contains(&n))
            })
        })
        .collect();
    if docs.is_empty() {
        bail!("no session documents in {}", path.display());
    }
    if wp < FIRST_XML_WP {
        return validate_toc(wp, &docs, o);
    }
    let results: Vec<Result<(Vec<SessionResult>, TextStats)>> = docs
        .par_iter()
        .map(|(name, d)| {
            let (ps, st) =
                oldtext::parse_text_protocol_stats(wp, &d.text, &d.nr, &d.date).with_context(|| name.clone())?;
            let mut out = Vec::new();
            for p in ps {
                let xp = data_dir.join(crate::fetch::xml_rel_path(wp, p.session));
                let xb = std::fs::read(&xp).with_context(|| format!("reading {}", xp.display()))?;
                let x = xmlparse::parse(&xb).with_context(|| xp.display().to_string())?;
                if x.session != p.session {
                    bail!("{} holds session {} instead of {}", xp.display(), x.session, p.session);
                }
                if o.dump {
                    dump(&x.speeches, &p.speeches);
                }
                for s in x.speeches.iter().chain(&p.speeches).filter(|s| o.show.contains(&s.rede_id)) {
                    println!("== {}\n{}\n-- comments: {:?}\n", speech_line(s), s.main_text(), s.comments);
                }
                out.push(compare(p.session, &x.speeches, &xml_entries(&xb), &p.speeches, o.verbose));
            }
            Ok((out, st))
        })
        .collect();
    let elapsed = t0.elapsed();
    let mut rs = Vec::new();
    let mut stats = TextStats::default();
    for r in results {
        match r {
            Ok((r, st)) => {
                stats.merge(&st);
                rs.extend(r);
            }
            Err(e) => eprintln!("skipped: {e:#}"),
        }
    }
    rs.sort_by_key(|r| r.session);
    if o.verbose {
        for r in &rs {
            println!(
                "session {} (speech recall {:.3}, precision {:.3})",
                r.session,
                r.speech.recall(),
                r.speech.precision()
            );
            for e in &r.examples {
                println!("{e}");
            }
        }
        println!();
    }
    let (mut sp, mut tu, mut an) = (Score::default(), Score::default(), Score::default());
    for r in &rs {
        sp.add(&r.speech);
        tu.add(&r.turn);
        an.add(&r.annex);
    }
    println!("WP {wp}: {} sessions parsed and compared in {:.2}s", rs.len(), elapsed.as_secs_f64());
    let per = |f: fn(&SessionResult) -> &Score| rs.iter().map(|r| (r.session, f(r).clone())).collect::<Vec<_>>();
    print_score("speeches (non-chair, plenary)", &sp, &per(|r| &r.speech));
    print_score("turns (speaker runs; Zwischenfrage convention-neutral)", &tu, &per(|r| &r.turn));
    print_score("annex speeches (zu Protokoll)", &an, &per(|r| &r.annex));
    let incomplete: Vec<u32> = rs.iter().filter(|r| r.speech.xml_incomplete()).map(|r| r.session).collect();
    let (mut sp2, mut tu2) = (Score::default(), Score::default());
    for r in rs.iter().filter(|r| !r.speech.xml_incomplete()) {
        sp2.add(&r.speech);
        tu2.add(&r.turn);
    }
    println!(
        "sessions whose XML has < 85% of the text's words (speeches missing in the XML): {} {:?}",
        incomplete.len(),
        incomplete
    );
    println!(
        "  without them: speeches recall {:.4}, precision {:.4}; turns recall {:.4}, precision {:.4}",
        sp2.recall(),
        sp2.precision(),
        tu2.recall(),
        tu2.precision()
    );
    println!(
        "not compared: {} text speeches aligned to XML turns outside <rede> (unstructured Fragestunden/Befragungen)",
        sp.skipped
    );
    if !stats.unknown_parties.is_empty() {
        println!("unknown party labels in heads: {:?}", stats.unknown_parties);
    }
    println!("missing Schluss marker: {} sessions", stats.missing_schluss);
    let mut worst: Vec<&SessionResult> = rs.iter().collect();
    let f1 = |s: &Score| s.recall() + s.precision();
    worst.sort_by(|a, b| f1(&a.speech).total_cmp(&f1(&b.speech)));
    println!("worst sessions by speech recall+precision (speech r/p, turn r/p, xml/text speeches):");
    for r in worst.iter().take(o.worst) {
        println!(
            "  {}: {:.3}/{:.3}  {:.3}/{:.3}  ({}/{})",
            r.session,
            r.speech.recall(),
            r.speech.precision(),
            r.turn.recall(),
            r.turn.precision(),
            r.speech.n_xml,
            r.speech.n_txt
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcs_alignment() {
        let a: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let b: Vec<String> = ["a", "c", "x", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(align(&a, &b), vec![(0, 0), (2, 1), (3, 3)]);
        assert!(align(&a, &[]).is_empty());
    }

    #[test]
    fn name_keys() {
        assert_eq!(name_key(Some("Evers-Meyer")), "eversmeyer");
        assert_eq!(name_key(Some("de Maizière")), "maiziere");
        assert_eq!(name_key(Some("Dağdelen")), name_key(Some("Dagdelen")));
        assert_eq!(name_key(None), "");
    }

    #[test]
    fn quantiles() {
        let v = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert_eq!(quantile(&v, 0.5), 3.0);
        assert_eq!(quantile(&v, 0.0), 1.0);
        assert!((quantile(&v, 0.1) - 1.4).abs() < 1e-9);
    }

    #[test]
    fn loose_xml_turns() {
        let xml = br#"<dbtplenarprotokoll><vorspann><p klasse="redner"><redner><name><nachname>V</nachname></name></redner></p></vorspann>
<sitzungsverlauf><tagesordnungspunkt><p klasse="redner"><redner><name><nachname>de Maiziere</nachname></name></redner>x</p>
<rede id="1"><p klasse="redner"><redner><name><nachname>A</nachname></name></redner></p></rede></tagesordnungspunkt></sitzungsverlauf></dbtplenarprotokoll>"#;
        assert_eq!(xml_entries(xml), vec![XEntry::Loose("maiziere".into()), XEntry::Rede]);
    }

    /// Effect of the orthography/OCR normalization (`text::normalized_words`) on MTLD:
    /// `BTVOCAB_DATA=data NORM_WP=10 cargo test --release -- --ignored normalization_effect --nocapture`
    #[test]
    #[ignore]
    fn normalization_effect() {
        use crate::text::{Stemmer, normalized_words, words};
        let dir = PathBuf::from(std::env::var("BTVOCAB_DATA").unwrap_or_else(|_| "data".into()));
        let wp: u16 = std::env::var("NORM_WP").ok().and_then(|s| s.parse().ok()).unwrap_or(10);
        let Ok(conn) = Connection::open(dir.join("btvocab.sqlite")) else { return };
        let mut st = conn
            .prepare(
                "SELECT text FROM speech WHERE source = 'bt-text' AND wahlperiode = ?1
                 AND length(text) > 1500 AND (role_kind IS NULL OR role_kind = 'regierung')
                 ORDER BY id LIMIT 3000",
            )
            .unwrap();
        let texts: Vec<String> = st.query_map([wp], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        let stem = Stemmer::new();
        let (mut a, mut b, mut diffs) = (Vec::new(), Vec::new(), Vec::new());
        let (mut n_tok, mut n_changed, mut ty_a, mut ty_b) = (0usize, 0usize, 0usize, 0usize);
        for t in &texts {
            let w0: Vec<String> = words(t).into_iter().map(String::from).collect();
            let w1 = normalized_words(t);
            n_tok += w0.len();
            if w0.len() == w1.len() {
                n_changed += w0.iter().zip(&w1).filter(|(x, y)| x != y).count();
            }
            let s0: Vec<String> = w0.iter().map(|w| stem.stem(w)).collect();
            let s1: Vec<String> = w1.iter().map(|w| stem.stem(w)).collect();
            ty_a += s0.iter().collect::<std::collections::HashSet<_>>().len();
            ty_b += s1.iter().collect::<std::collections::HashSet<_>>().len();
            if let (Some(x), Some(y)) = (crate::metrics::mtld(&s0), crate::metrics::mtld(&s1)) {
                a.push(x);
                b.push(y);
                diffs.push(y - x);
            }
        }
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        diffs.sort_by(f64::total_cmp);
        println!(
            "WP {wp}: {} speeches, {n_tok} tokens, {n_changed} changed ({:.3}%); types per speech {:.2} -> {:.2}; \
             MTLD mean {:.2} -> {:.2} (diff mean {:+.3}, median {:+.3}, q05 {:+.3}, q95 {:+.3})",
            texts.len(),
            100.0 * n_changed as f64 / n_tok.max(1) as f64,
            ty_a as f64 / texts.len().max(1) as f64,
            ty_b as f64 / texts.len().max(1) as f64,
            mean(&a),
            mean(&b),
            mean(&diffs),
            quantile(&diffs, 0.5),
            quantile(&diffs, 0.05),
            quantile(&diffs, 0.95),
        );
    }
}

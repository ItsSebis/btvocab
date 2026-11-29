//! MdB-Stammdaten ("Stammdaten aller Abgeordneten seit 1949", Bundestag Open Data): resolve
//! text-protocol speakers (WP 1–17 heads carry only `[Dr.] Name [(Ort)] (PARTEI)`) to the
//! official MdB id — the same id space as the `redner id` of the XML protocols.
//!
//! File: `<data-dir>/stammdaten/MdB-Stammdaten.zip` (`btvocab fetch --stammdaten`), holding
//! `MDB_STAMMDATEN.XML`. Matching (`Index::resolve`): candidates = MdBs of the Wahlperiode with
//! the same surname (any historical name, folded); then narrowed by party family, Ortszusatz
//! and first name, each only when it leaves at least one candidate; a unique MdB id is the
//! result, ambiguous or unknown names stay unresolved. OCR-damaged surnames (one edit, ≥ 5
//! letters) are tried when the exact surname has no candidate and party/Ort make it unique.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const REL_PATH: &str = "stammdaten/MdB-Stammdaten.zip";
const OPENDATA_PAGE: &str = "https://www.bundestag.de/services/opendata";
const FALLBACK_URL: &str = "https://www.bundestag.de/resource/blob/472878/MdB-Stammdaten.zip";

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(REL_PATH)
}

/// `fetch --stammdaten`: download the current zip (URL taken from the Open Data page).
pub fn fetch(data_dir: &Path, force: bool) -> Result<()> {
    let p = path(data_dir);
    if p.exists() && !force {
        eprintln!("{} exists (use --force to re-download)", p.display());
        return Ok(());
    }
    let agent = crate::dip::agent();
    let url = crate::dip::download(&agent, OPENDATA_PAGE)
        .ok()
        .flatten()
        .and_then(|page| {
            let page = String::from_utf8_lossy(&page).into_owned();
            let e = page.find("MdB-Stammdaten.zip")?;
            let s = page[..e].rfind("\"/resource/blob/")? + 1;
            Some(format!("https://www.bundestag.de{}MdB-Stammdaten.zip", &page[s..e]))
        })
        .unwrap_or_else(|| FALLBACK_URL.to_string());
    eprintln!("downloading {url}");
    let bytes = crate::dip::download(&agent, &url)?.context("MdB-Stammdaten.zip: not found")?;
    // sanity check before writing: must be a zip holding the XML
    load_bytes(&bytes).context("downloaded file is not a valid MdB-Stammdaten.zip")?;
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, bytes)?;
    eprintln!("saved {}", p.display());
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct Name {
    pub nachname: String,
    pub vorname: String,
    pub ortszusatz: String,
}

#[derive(Debug, Clone, Default)]
pub struct Membership {
    pub wp: u16,
    /// Canonical party labels (as in turn heads, `oldtext::head_party`) of the Fraktionen/Gruppen.
    pub fraktionen: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Mdb {
    pub id: String,
    pub names: Vec<Name>,
    pub wps: Vec<Membership>,
}

/// Stammdaten `INS_LANG` of a Fraktion/Gruppe → the label used in turn heads.
pub fn fraktion_label(ins: &str) -> String {
    let s = ins.trim();
    let l = s.to_lowercase();
    let m = |p: &str| l.contains(p);
    let label = if m("christlich") || m("cdu/csu") || m("kraft/oberländer") {
        "CDU/CSU"
    } else if m("sozialdemokrat") || m("der spd") {
        "SPD"
    } else if m("freien demokrat") || m("der fdp") {
        "FDP"
    } else if l == "fraktion bündnis 90/die grünen" {
        "BÜNDNIS 90/DIE GRÜNEN"
    } else if m("bündnis 90") {
        "BÜNDNIS 90/GRÜNE"
    } else if m("grünen") {
        "GRÜNE"
    } else if m("alternative für deutschland") {
        "AfD"
    } else if m("linke liste") {
        "PDS/Linke Liste"
    } else if m("demokratischen sozialismus") {
        "PDS"
    } else if m("linke") {
        "DIE LINKE"
    } else if m("wagenknecht") {
        "BSW"
    } else if m("fraktionslos") {
        "fraktionslos"
    } else if m("deutsche partei bayern") || m("dp/dpb") {
        "DP/DPB"
    } else if m("deutsche partei") {
        "DP"
    } else if m("freie volkspartei") {
        "FVP"
    } else if m("gemeinschaftsblock") {
        "BHE-DG"
    } else if m("heimatvertriebenen") {
        "GB/BHE"
    } else if m("föderalistische") {
        "FU"
    } else if m("bayernpartei") {
        "BP"
    } else if m("kommunistische") {
        "KPD"
    } else if m("demokratische arbeitsgemeinschaft") {
        "DA"
    } else if m("wirtschaftliche aufbau") || m("wav") {
        "WAV"
    } else if m("zentrum") {
        "Z"
    } else if m("reichspartei") || m("drp") {
        "DRP"
    } else {
        s
    };
    label.to_string()
}

/// Coarse family for matching heads against Stammdaten Fraktionen (labels changed over time).
pub fn family(label: &str) -> String {
    match label {
        "CDU" | "CSU" | "CDU/CSU" => "union",
        "GRÜNE" | "BÜNDNIS 90/GRÜNE" | "BÜNDNIS 90/DIE GRÜNEN" => "gruene",
        "PDS" | "PDS/Linke Liste" | "DIE LINKE" => "linke",
        "DP" | "DP/DPB" | "FVP" => "dp",
        "GB/BHE" | "BHE-DG" => "bhe",
        "DRP" | "NR" => "drp",
        "FU" | "BP" | "Z" => "fu",
        other => other,
    }
    .to_string()
}

/// Surname key: last word, letters only, lowercase, diacritics of non-German letters folded
/// (same folding as the WP 18 validation).
pub fn name_key(s: &str) -> String {
    let last = s.split_whitespace().last().unwrap_or("");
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

fn first_name_key(s: &str) -> String {
    s.split([' ', '-']).next().map(name_key).unwrap_or_default()
}

fn ort_key(s: &str) -> String {
    s.trim().trim_start_matches('(').trim_end_matches(')').trim().to_lowercase()
}

/// Parse `MDB_STAMMDATEN.XML`.
pub fn parse_xml(xml: &[u8]) -> Result<Vec<Mdb>> {
    use quick_xml::events::Event;
    let mut rd = quick_xml::Reader::from_reader(xml);
    rd.config_mut().expand_empty_elements = true;
    let mut out = Vec::new();
    let mut cur = Mdb::default();
    let mut name = Name::default();
    let mut wp = Membership::default();
    let (mut insart, mut inslang) = (String::new(), String::new());
    let mut depth = 0usize;
    let mut text = String::new();
    let mut buf = Vec::new();
    loop {
        match rd.read_event_into(&mut buf)? {
            Event::Start(_) => {
                depth += 1;
                text.clear();
            }
            Event::Text(t) => text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) => {
                if let Ok(Some(ch)) = r.resolve_char_ref() {
                    text.push(ch);
                } else {
                    text.push_str(match r.as_ref() {
                        "lt" => "<",
                        "gt" => ">",
                        "amp" => "&",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    });
                }
            }
            Event::End(e) => {
                let v = std::mem::take(&mut text).trim().to_string();
                match e.name().as_ref() {
                    "ID" if depth == 3 => cur.id = v,
                    "NACHNAME" => name.nachname = v,
                    "VORNAME" => name.vorname = v,
                    "ORTSZUSATZ" => name.ortszusatz = v,
                    "WP" => wp.wp = v.parse().unwrap_or(0),
                    "INSART_LANG" => insart = v,
                    "INS_LANG" => inslang = v,
                    _ => {}
                }
                depth -= 1;
                match e.name().as_ref() {
                    "NAME" => cur.names.push(std::mem::take(&mut name)),
                    "INSTITUTION" => {
                        if insart.trim() == "Fraktion/Gruppe" {
                            let l = fraktion_label(&inslang);
                            if !wp.fraktionen.contains(&l) {
                                wp.fraktionen.push(l);
                            }
                        }
                        insart.clear();
                        inslang.clear();
                    }
                    "WAHLPERIODE" => cur.wps.push(std::mem::take(&mut wp)),
                    "MDB" => out.push(std::mem::take(&mut cur)),
                    _ => {}
                }
            }

            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

pub fn load_bytes(zip_bytes: &[u8]) -> Result<Vec<Mdb>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).context("reading zip")?;
    let mut e = zip.by_name("MDB_STAMMDATEN.XML").context("MDB_STAMMDATEN.XML missing in zip")?;
    let mut xml = Vec::new();
    e.read_to_end(&mut xml)?;
    let mdbs = parse_xml(&xml)?;
    anyhow::ensure!(!mdbs.is_empty(), "no MDB entries");
    Ok(mdbs)
}

/// Load the Stammdaten index if the file exists (`None` otherwise).
pub fn load(data_dir: &Path) -> Result<Option<Index>> {
    let p = path(data_dir);
    if !p.exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
    Ok(Some(Index::new(load_bytes(&bytes).with_context(|| p.display().to_string())?)))
}

struct Entry {
    mdb: usize,
    fraktionen: Vec<String>,
}

pub struct Index {
    pub mdbs: Vec<Mdb>,
    /// (wp, surname key) → MdBs of that WP with that (historical) surname.
    by_name: HashMap<(u16, String), Vec<usize>>,
    /// wp → (surname key, mdb) for OCR-tolerant lookup.
    by_wp: HashMap<u16, Vec<(String, usize)>>,
}

/// What a turn head tells about the speaker.
#[derive(Debug, Clone, Default)]
pub struct Query<'a> {
    pub wp: u16,
    pub nachname: &'a str,
    pub vorname: Option<&'a str>,
    pub ortszusatz: Option<&'a str>,
    pub party: Option<&'a str>,
}

impl Index {
    pub fn new(mdbs: Vec<Mdb>) -> Index {
        let mut by_name: HashMap<(u16, String), Vec<usize>> = HashMap::new();
        let mut by_wp: HashMap<u16, Vec<(String, usize)>> = HashMap::new();
        for (i, m) in mdbs.iter().enumerate() {
            for w in &m.wps {
                let mut keys: Vec<String> = m.names.iter().map(|n| name_key(&n.nachname)).collect();
                keys.sort();
                keys.dedup();
                for k in keys {
                    by_name.entry((w.wp, k.clone())).or_default().push(i);
                    by_wp.entry(w.wp).or_default().push((k, i));
                }
            }
        }
        Index { mdbs, by_name, by_wp }
    }

    fn entries(&self, wp: u16, ids: &[usize]) -> Vec<Entry> {
        let mut out: Vec<Entry> = Vec::new();
        for &i in ids {
            if out.iter().any(|e| e.mdb == i) {
                continue;
            }
            let fr = self.mdbs[i].wps.iter().filter(|w| w.wp == wp).flat_map(|w| w.fraktionen.clone()).collect();
            out.push(Entry { mdb: i, fraktionen: fr });
        }
        out
    }

    /// Narrow candidates by party family, Ortszusatz and first name (each only if it leaves one
    /// or more); unique → index into `mdbs`.
    fn narrow(&self, q: &Query, mut c: Vec<Entry>, strict_party: bool) -> Option<usize> {
        if let Some(p) = q.party.filter(|p| *p != "fraktionslos") {
            let f = family(p);
            let k: Vec<Entry> = c.drain(..).collect();
            let (yes, no): (Vec<Entry>, Vec<Entry>) =
                k.into_iter().partition(|e| e.fraktionen.iter().any(|x| family(x) == f));
            c = if !yes.is_empty() || strict_party { yes } else { no };
        }
        if let Some(o) = q.ortszusatz.map(ort_key).filter(|o| !o.is_empty()) {
            let ok: Vec<usize> = c
                .iter()
                .enumerate()
                .filter(|(_, e)| self.mdbs[e.mdb].names.iter().any(|n| ort_key(&n.ortszusatz) == o))
                .map(|(k, _)| k)
                .collect();
            if !ok.is_empty() {
                c = c.into_iter().enumerate().filter(|(k, _)| ok.contains(k)).map(|(_, e)| e).collect();
            }
        }
        if let Some(v) = q.vorname.map(first_name_key).filter(|v| !v.is_empty()) {
            let ok: Vec<bool> = c
                .iter()
                .map(|e| {
                    self.mdbs[e.mdb].names.iter().any(|n| n.vorname.split([' ', '-']).any(|t| name_key(t) == v))
                })
                .collect();
            if ok.iter().any(|&b| b) {
                c = c.into_iter().zip(ok).filter(|(_, b)| *b).map(|(e, _)| e).collect();
            }
        }
        match c.as_slice() {
            [e] => Some(e.mdb),
            _ => None,
        }
    }

    /// Resolve a speaker to the MdB id; `None` if unknown or ambiguous.
    pub fn resolve(&self, q: &Query) -> Option<&str> {
        let key = name_key(q.nachname);
        if key.is_empty() {
            return None;
        }
        if let Some(ids) = self.by_name.get(&(q.wp, key.clone())) {
            let c = self.entries(q.wp, ids);
            return self.narrow(q, c, false).map(|i| self.mdbs[i].id.as_str());
        }
        // OCR-damaged surname: one edit, long names only, party required and must agree.
        if key.chars().count() < 5 || q.party.is_none() {
            return None;
        }
        let kc: Vec<char> = key.chars().collect();
        let ids: Vec<usize> = self
            .by_wp
            .get(&q.wp)?
            .iter()
            .filter(|(k, _)| {
                let c: Vec<char> = k.chars().collect();
                c.len().abs_diff(kc.len()) <= 1 && crate::oldtext::osa_distance(&kc, &c) == 1
            })
            .map(|(_, i)| *i)
            .collect();
        if ids.is_empty() {
            return None;
        }
        let c = self.entries(q.wp, &ids);
        self.narrow(q, c, true).map(|i| self.mdbs[i].id.as_str())
    }

    /// Fraktionen of an MdB in a WP.
    #[cfg(test)]
    pub fn fraktionen(&self, id: &str, wp: u16) -> Vec<String> {
        self.mdbs
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.wps.iter().filter(|w| w.wp == wp).flat_map(|w| w.fraktionen.clone()).collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?><DOCUMENT><VERSION>1</VERSION>
<MDB><ID>11000001</ID><NAMEN><NAME><NACHNAME>Müller</NACHNAME><VORNAME>Hans</VORNAME><ORTSZUSATZ>(Berlin)</ORTSZUSATZ><ADEL/><PRAEFIX/></NAME></NAMEN>
<BIOGRAFISCHE_ANGABEN><PARTEI_KURZ>CDU</PARTEI_KURZ></BIOGRAFISCHE_ANGABEN>
<WAHLPERIODEN><WAHLPERIODE><WP>5</WP><INSTITUTIONEN><INSTITUTION><INSART_LANG>Fraktion/Gruppe</INSART_LANG><INS_LANG>Fraktion der Christlich Demokratischen Union/Christlich - Sozialen Union</INS_LANG></INSTITUTION>
<INSTITUTION><INSART_LANG>Ausschuss</INSART_LANG><INS_LANG>Haushaltsausschuss</INS_LANG></INSTITUTION></INSTITUTIONEN></WAHLPERIODE></WAHLPERIODEN></MDB>
<MDB><ID>11000002</ID><NAMEN><NAME><NACHNAME>Müller</NACHNAME><VORNAME>Karl Otto</VORNAME><ORTSZUSATZ/></NAME></NAMEN>
<WAHLPERIODEN><WAHLPERIODE><WP>5</WP><INSTITUTIONEN><INSTITUTION><INSART_LANG>Fraktion/Gruppe</INSART_LANG><INS_LANG>Fraktion der Sozialdemokratischen Partei Deutschlands</INS_LANG></INSTITUTION></INSTITUTIONEN></WAHLPERIODE></WAHLPERIODEN></MDB>
<MDB><ID>11000003</ID><NAMEN><NAME><NACHNAME>Müller</NACHNAME><VORNAME>Eva</VORNAME><ORTSZUSATZ>(Köln)</ORTSZUSATZ></NAME></NAMEN>
<WAHLPERIODEN><WAHLPERIODE><WP>5</WP><INSTITUTIONEN><INSTITUTION><INSART_LANG>Fraktion/Gruppe</INSART_LANG><INS_LANG>Fraktion der Sozialdemokratischen Partei Deutschlands</INS_LANG></INSTITUTION></INSTITUTIONEN></WAHLPERIODE></WAHLPERIODEN></MDB>
<MDB><ID>11000004</ID><NAMEN><NAME><NACHNAME>Broll</NACHNAME><VORNAME>Werner</VORNAME></NAME></NAMEN>
<WAHLPERIODEN><WAHLPERIODE><WP>8</WP><INSTITUTIONEN><INSTITUTION><INSART_LANG>Fraktion/Gruppe</INSART_LANG><INS_LANG>Fraktion der Christlich Demokratischen Union/Christlich - Sozialen Union</INS_LANG></INSTITUTION></INSTITUTIONEN></WAHLPERIODE></WAHLPERIODEN></MDB>
</DOCUMENT>"#;

    fn idx() -> Index {
        Index::new(parse_xml(XML.as_bytes()).unwrap())
    }

    #[test]
    fn parse() {
        let m = parse_xml(XML.as_bytes()).unwrap();
        assert_eq!(m.len(), 4);
        assert_eq!(m[0].id, "11000001");
        assert_eq!(m[0].names[0].ortszusatz, "(Berlin)");
        assert_eq!(m[0].wps[0].fraktionen, vec!["CDU/CSU"]);
        assert_eq!(m[1].names[0].vorname, "Karl Otto");
    }

    #[test]
    fn labels() {
        assert_eq!(fraktion_label("Fraktion DIE LINKE."), "DIE LINKE");
        assert_eq!(fraktion_label("Gruppe der Partei des Demokratischen Sozialismus/Linke Liste"), "PDS/Linke Liste");
        assert_eq!(fraktion_label("Fraktion Gesamtdeutscher Block / Block der Heimatvertriebenen und Entrechteten"), "GB/BHE");
        assert_eq!(fraktion_label("Fraktion Deutsche Partei/Deutsche Partei Bayern"), "DP/DPB");
        assert_eq!(fraktion_label("Fraktion Deutsche Zentrums-Partei"), "Z");
        assert_eq!(family("F.D.P."), "F.D.P.");
        assert_eq!(family("CSU"), "union");
    }

    #[test]
    fn resolve() {
        let ix = idx();
        let q = |n, v, o, p| Query { wp: 5, nachname: n, vorname: v, ortszusatz: o, party: p };
        // party decides
        assert_eq!(ix.resolve(&q("Müller", None, None, Some("CDU/CSU"))), Some("11000001"));
        // two SPD Müllers: Ort or first name decides, otherwise ambiguous
        assert_eq!(ix.resolve(&q("Müller", None, None, Some("SPD"))), None);
        assert_eq!(ix.resolve(&q("Müller", None, Some("Köln"), Some("SPD"))), Some("11000003"));
        assert_eq!(ix.resolve(&q("Müller", Some("Karl"), None, Some("SPD"))), Some("11000002"));
        // not an MdB in that WP
        assert_eq!(ix.resolve(&q("Schmidt", None, None, Some("SPD"))), None);
        assert_eq!(ix.resolve(&Query { wp: 6, nachname: "Müller", ..Default::default() }), None);
        // OCR: "Broil" → Broll, only with agreeing party
        let b = |p| Query { wp: 8, nachname: "Broil", party: p, ..Default::default() };
        assert_eq!(ix.resolve(&b(Some("CDU/CSU"))), Some("11000004"));
        assert_eq!(ix.resolve(&b(Some("SPD"))), None);
        assert_eq!(ix.resolve(&b(None)), None);
        assert_eq!(ix.fraktionen("11000004", 8), vec!["CDU/CSU"]);
    }

    /// `BTVOCAB_DATA=… cargo test -- --ignored stammdaten`
    #[test]
    #[ignore]
    fn real_file() {
        let dir = PathBuf::from(std::env::var("BTVOCAB_DATA").unwrap_or_else(|_| "data".into()));
        let Some(ix) = load(&dir).unwrap() else { return };
        assert!(ix.mdbs.len() > 4000);
        let q = Query { wp: 1, nachname: "Adenauer", party: Some("CDU"), ..Default::default() };
        assert_eq!(ix.resolve(&q), Some("11000009"));
    }
}

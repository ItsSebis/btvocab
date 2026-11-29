//! `parse`: downloaded official XML → speech / comment / quote rows (source 'bt-xml').
//! Incremental: a protocol is re-parsed only when its file fingerprint changed.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};

use rayon::prelude::*;
use rusqlite::{Connection, params};

use crate::comments::canonical_party;
use crate::dip::fingerprint;
use crate::xmlparse::{self, Protocol, Speaker};
use crate::zenodo::{infer_parties, normalize_role, role_kind};

pub const SOURCE: &str = "bt-xml";

pub struct ParseStats {
    pub protocols: usize,
    pub skipped: usize,
    pub speeches: usize,
    pub failed: usize,
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// Upstream XML sometimes duplicates a whole speaker block inside itself
/// ("SvenjaSvenja", "SPDSPD", redner id="11005217 999990074"). Undo exact doubling.
fn dedouble(s: &str) -> &str {
    let n = s.len();
    if n >= 2 && n % 2 == 0 && s.is_char_boundary(n / 2) && s[..n / 2] == s[n / 2..] {
        &s[..n / 2]
    } else {
        s
    }
}

fn clean(s: &Option<String>) -> Option<String> {
    opt(s).map(|v| dedouble(v).to_string())
}

fn is_iso_date(d: &str) -> bool {
    let b = d.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn speaker_id(sp: &Speaker) -> Option<String> {
    opt(&sp.id).and_then(|v| v.split_whitespace().next()).map(str::to_string)
}

fn speaker_name(sp: &Speaker) -> Option<String> {
    let parts: Vec<String> = [&sp.titel, &sp.vorname, &sp.namenszusatz, &sp.nachname]
        .into_iter()
        .filter_map(clean)
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Normalize a Fraktion label to the labels used everywhere else. Unrecognized values
/// (markup errors such as "Bremen", "SPDCDU/CSU", text spill-over) become NULL, so the
/// party is inferred from the speaker's other speeches instead.
fn fraktion(sp: &Speaker) -> Option<String> {
    let raw = clean(&sp.fraktion)?;
    let squashed = raw.replace("BÜNDNIS90", "BÜNDNIS 90");
    canonical_party(&squashed)
        .filter(|c| squashed.len() <= c.len() + 4) // reject concatenations / spill-over
        .map(str::to_string)
}

pub fn parse_all(conn: &mut Connection, data_dir: &Path, force: bool) -> Result<ParseStats> {
    let start = Instant::now();
    let todo: Vec<(u16, u32, String, Option<String>)> = {
        let mut stmt = conn.prepare(
            "SELECT wahlperiode, session, xml_path, parsed_hash FROM protocol
             WHERE status = 'ok' AND xml_path IS NOT NULL ORDER BY wahlperiode, session",
        )?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    // DIP dates as fallback for malformed XML dates (e.g. sitzung-datum="02014" in WP 18).
    let dip_dates: std::collections::HashMap<(u16, u32), String> = {
        let mut stmt = conn.prepare("SELECT wahlperiode, session, date FROM protocol WHERE date IS NOT NULL")?;
        stmt.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut st = ParseStats { protocols: todo.len(), skipped: 0, speeches: 0, failed: 0 };

    // Read + fingerprint + parse in parallel; write sequentially.
    let parsed: Vec<(u16, u32, String, Result<Option<Protocol>>)> = todo
        .into_par_iter()
        .map(|(wp, session, rel, parsed_hash)| {
            let bytes = match std::fs::read(data_dir.join(&rel)) {
                Ok(b) => b,
                Err(e) => return (wp, session, String::new(), Err(anyhow::anyhow!("{rel}: {e}"))),
            };
            let fp = fingerprint(&bytes);
            if !force && parsed_hash.as_deref() == Some(fp.as_str()) {
                return (wp, session, fp, Ok(None));
            }
            let r = xmlparse::parse(&bytes)
                .with_context(|| rel.clone())
                .and_then(|p| {
                    // Upstream files are occasionally mislabelled (dserver 18020.xml contains
                    // session 21) — never attribute speeches to the wrong session.
                    if (p.wahlperiode, p.session) != (wp, session) {
                        anyhow::bail!(
                            "{rel} contains protocol {}/{} instead of {wp}/{session}",
                            p.wahlperiode,
                            p.session
                        );
                    }
                    Ok(Some(p))
                });
            (wp, session, fp, r)
        })
        .collect();

    let tx = conn.transaction()?;
    {
        let mut del = tx.prepare(
            "DELETE FROM speech WHERE source = ?1 AND wahlperiode = ?2 AND session = ?3",
        )?;
        let mut ins = tx.prepare(
            "INSERT INTO speech (id, rede_id, source, wahlperiode, session, date, speaker_id,
                speaker_name, fraktion, party, role, role_kind, chair_suspect, top_id, top_title, text)
             VALUES (?14, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, 0, ?11, ?12, ?13)",
        )?;
        let mut ins_c = tx.prepare("INSERT INTO comment (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;
        let mut ins_q = tx.prepare("INSERT INTO quote (speech_id, seq, text) VALUES (?1, ?2, ?3)")?;
        let mut done = tx.prepare(
            "UPDATE protocol SET parsed_hash = ?3 WHERE wahlperiode = ?1 AND session = ?2",
        )?;
        for (wp, session, fp, r) in parsed {
            let p = match r {
                Ok(None) => {
                    st.skipped += 1;
                    continue;
                }
                Ok(Some(p)) => p,
                Err(e) => {
                    eprintln!("  {wp}/{session}: skipped: {e:#}");
                    tx.execute(
                        "UPDATE protocol SET status = ?3 WHERE wahlperiode = ?1 AND session = ?2",
                        params![wp, session, format!("error: {e:#}")],
                    )?;
                    st.failed += 1;
                    continue;
                }
            };
            del.execute(params![SOURCE, wp, session])?;
            let date = if is_iso_date(&p.date) {
                p.date.clone()
            } else {
                dip_dates.get(&(wp, session)).cloned().unwrap_or_else(|| p.date.clone())
            };
            let mut seen = std::collections::HashMap::<&str, usize>::new();
            for sp in &p.speeches {
                // A rede_id can occur twice (e.g. main part + Anlage); keep both, suffix the 2nd.
                let n = seen.entry(sp.rede_id.as_str()).or_default();
                *n += 1;
                let sid = if *n == 1 {
                    format!("xml:{}", sp.rede_id)
                } else {
                    format!("xml:{}#{}", sp.rede_id, n)
                };
                let role = opt(&sp.speaker.rolle_lang)
                    .or(opt(&sp.speaker.rolle_kurz))
                    .map(normalize_role);
                let text = sp.main_text();
                ins.execute(params![
                    sp.rede_id,
                    SOURCE,
                    wp,
                    session,
                    date,
                    speaker_id(&sp.speaker),
                    speaker_name(&sp.speaker),
                    fraktion(&sp.speaker),
                    role,
                    role.as_deref().map(role_kind),
                    sp.top_id,
                    sp.top_title,
                    text,
                    sid,
                ])?;
                for (i, c) in sp.comments.iter().enumerate() {
                    ins_c.execute(params![sid, i as i64, c])?;
                }
                for (i, q) in sp.quotes.iter().enumerate() {
                    ins_q.execute(params![sid, i as i64, q])?;
                }
                st.speeches += 1;
            }
            done.execute(params![wp, session, fp])?;
        }
    }
    infer_parties(&tx)?;
    tx.commit()?;
    eprintln!("parse finished in {:.1}s", start.elapsed().as_secs_f64());
    Ok(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(fr: &str) -> Speaker {
        Speaker { fraktion: Some(fr.to_string()), ..Default::default() }
    }

    #[test]
    fn cleans_upstream_errors() {
        assert_eq!(dedouble("SvenjaSvenja"), "Svenja");
        assert_eq!(dedouble("Anna"), "Anna");
        assert_eq!(fraktion(&sp("SPDSPD")).as_deref(), Some("SPD"));
        assert_eq!(fraktion(&sp("SPDCDU/CSU")), None);
        assert_eq!(fraktion(&sp("Bremen")), None);
        assert_eq!(fraktion(&sp("BÜNDNIS90/DIE GRÜNEN")).as_deref(), Some("BÜNDNIS 90/DIE GRÜNEN"));
        assert_eq!(fraktion(&sp("CDU/CSU: Ich glaube, ich habe auch nicht gesagt – –")), None);
        assert_eq!(fraktion(&sp("fraktionslos")).as_deref(), Some("fraktionslos"));
        assert_eq!(fraktion(&sp("DIE LINKE")).as_deref(), Some("DIE LINKE"));
        let s = Speaker { id: Some("11005217 999990074".into()), ..Default::default() };
        assert_eq!(speaker_id(&s).as_deref(), Some("11005217"));
        assert!(is_iso_date("2014-02-13"));
        assert!(!is_iso_date("02014"));
    }
}

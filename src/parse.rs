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

fn speaker_name(sp: &Speaker) -> Option<String> {
    let parts: Vec<&str> = [&sp.titel, &sp.vorname, &sp.namenszusatz, &sp.nachname]
        .into_iter()
        .filter_map(opt)
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Normalize a Fraktion label from the XML to the labels used everywhere else.
fn fraktion(sp: &Speaker) -> Option<String> {
    let raw = opt(&sp.fraktion)?;
    Some(
        canonical_party(raw)
            .map(str::to_string)
            .unwrap_or_else(|| raw.to_string()),
    )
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
            let r = xmlparse::parse(&bytes).with_context(|| rel.clone()).map(Some);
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
                    eprintln!("  {wp}/{session}: parse failed: {e:#}");
                    st.failed += 1;
                    continue;
                }
            };
            del.execute(params![SOURCE, wp, session])?;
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
                    p.date,
                    opt(&sp.speaker.id),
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

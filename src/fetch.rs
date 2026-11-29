//! `fetch`: discover protocols via DIP, download official XML (WP 19+) incrementally,
//! optionally download per-WP archives (`ppNN.zip`) for older Wahlperioden.

use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;
use rusqlite::{Connection, OptionalExtension, params};

use crate::dip::{self, Dip};

pub struct FetchOptions {
    pub wahlperioden: Vec<u16>,
    /// Re-download even if unchanged.
    pub force: bool,
    /// Parallel downloads (kept small; DIP asks for ≤ 25 concurrent requests).
    pub jobs: usize,
}

pub fn xml_rel_path(wp: u16, session: u32) -> String {
    format!("raw/xml/{wp:02}/{wp:02}{session:03}.xml")
}

pub struct FetchStats {
    pub listed: usize,
    pub downloaded: usize,
    pub unchanged: usize,
    pub not_yet: usize,
    pub errors: usize,
}

pub fn fetch(conn: &Connection, data_dir: &Path, o: &FetchOptions) -> Result<FetchStats> {
    let mut dip = Dip::new(data_dir)?;
    let mut st = FetchStats { listed: 0, downloaded: 0, unchanged: 0, not_yet: 0, errors: 0 };

    // 1. Discovery.
    let mut todo = Vec::new();
    for &wp in &o.wahlperioden {
        if wp < 18 {
            eprintln!("WP {wp}: no structured XML before WP 18; use `fetch --archive` (old text format)");
            continue;
        }
        let metas = dip.list_protocols(wp)?;
        eprintln!("WP {wp}: {} protocols listed by DIP", metas.len());
        st.listed += metas.len();
        for m in metas {
            let prev: Option<(Option<String>, Option<String>, Option<String>)> = conn
                .query_row(
                    "SELECT fetched_updated, xml_path, status FROM protocol WHERE wahlperiode = ?1 AND session = ?2",
                    params![m.wahlperiode, m.session],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            conn.execute(
                "INSERT INTO protocol (wahlperiode, session, dip_id, date, dip_updated, pdf_url, xml_url, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending')
                 ON CONFLICT (wahlperiode, session) DO UPDATE SET
                   dip_id = excluded.dip_id, date = excluded.date, dip_updated = excluded.dip_updated,
                   pdf_url = excluded.pdf_url, xml_url = excluded.xml_url",
                params![m.wahlperiode, m.session, m.dip_id, m.date, m.updated, m.pdf_url, m.xml_url()],
            )?;
            let rel = xml_rel_path(m.wahlperiode, m.session);
            let on_disk = data_dir.join(&rel).exists();
            let unchanged = matches!(&prev, Some((fu, Some(_), Some(s))) if s == "ok" && *fu == m.updated);
            if !o.force && on_disk && unchanged {
                st.unchanged += 1;
            } else {
                todo.push(m);
            }
        }
    }

    // 2. Downloads (small parallel pool), then record results sequentially.
    eprintln!("downloading {} XML files…", todo.len());
    let agent = dip::agent();
    let pool = rayon::ThreadPoolBuilder::new().num_threads(o.jobs.clamp(1, 8)).build()?;
    let results: Vec<(dip::ProtocolMeta, Result<Option<Vec<u8>>>)> = pool.install(|| {
        todo.into_par_iter()
            .map(|m| {
                let r = dip::download(&agent, &m.xml_url());
                (m, r)
            })
            .collect()
    });
    let now = now_iso();
    for (m, r) in results {
        let rel = xml_rel_path(m.wahlperiode, m.session);
        match r {
            Ok(Some(bytes)) => {
                let path = data_dir.join(&rel);
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, &bytes)?;
                conn.execute(
                    "UPDATE protocol SET xml_path = ?3, xml_hash = ?4, fetched_at = ?5,
                        fetched_updated = dip_updated, status = 'ok'
                     WHERE wahlperiode = ?1 AND session = ?2",
                    params![m.wahlperiode, m.session, rel, dip::fingerprint(&bytes), now],
                )?;
                st.downloaded += 1;
            }
            Ok(None) => {
                conn.execute(
                    "UPDATE protocol SET status = 'no_xml_yet' WHERE wahlperiode = ?1 AND session = ?2",
                    params![m.wahlperiode, m.session],
                )?;
                st.not_yet += 1;
            }
            Err(e) => {
                eprintln!("  {}/{}: {e:#}", m.wahlperiode, m.session);
                conn.execute(
                    "UPDATE protocol SET status = ?3 WHERE wahlperiode = ?1 AND session = ?2",
                    params![m.wahlperiode, m.session, format!("error: {e:#}")],
                )?;
                st.errors += 1;
            }
        }
    }
    Ok(st)
}

/// Download `ppNN.zip` archives for the given (older) Wahlperioden into `<data>/raw/archive/`.
pub fn fetch_archives(data_dir: &Path, wps: &[u16], force: bool) -> Result<()> {
    let agent = dip::agent();
    let urls = dip::archive_urls(&agent)?;
    let dir = data_dir.join("raw/archive");
    std::fs::create_dir_all(&dir)?;
    for (wp, url) in urls.into_iter().filter(|(wp, _)| wps.contains(wp)) {
        let path = dir.join(format!("pp{wp:02}.zip"));
        if path.exists() && !force {
            eprintln!("WP {wp}: {} exists", path.display());
            continue;
        }
        eprintln!("WP {wp}: downloading {url}");
        match dip::download(&agent, &url)? {
            Some(bytes) => std::fs::write(&path, bytes)?,
            None => eprintln!("WP {wp}: not found (404)"),
        }
    }
    Ok(())
}

/// Current UTC time as ISO 8601 (no chrono dependency).
pub fn now_iso() -> String {
    now_iso_after(0)
}

/// UTC timestamp `secs` seconds from now (ISO 8601).
pub fn now_iso_after(secs: u64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64
        + secs as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths() {
        assert_eq!(super::xml_rel_path(19, 1), "raw/xml/19/19001.xml");
    }

    #[test]
    fn iso_format() {
        let s = super::now_iso();
        assert_eq!(s.len(), 20);
        assert!(s.starts_with("20"));
    }
}

//! Style ("mechanism") metrics that make lexical-diversity differences interpretable
//! (see docs/findings-afd-mtld.md):
//! - share of function words (closed word classes, `config/function_words.txt`),
//! - "wir/uns/unser…" rate (speaking about one's own side),
//! - "Sie/Ihnen/Ihr…" rate (capitalised: formal direct address of others),
//! - question and exclamation marks per 1,000 words,
//! - rare-word share: tokens whose lowercased form occurs ≤ `RARE_MAX` times in the whole
//!   Wahlperiode (corpus-dependent → computed in a second pass, per WP, see `compute_rare`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Instant;

use anyhow::Result;
use rayon::prelude::*;
use rusqlite::{Connection, params};

use crate::text;

/// Max. frequency (lowercased word form, within one Wahlperiode) for a token to count as rare.
pub const RARE_MAX: u32 = 3;
/// Bump when the rare-word definition changes.
pub const RARE_VERSION: i64 = 1;

static FUNCTION_WORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    include_str!("../config/function_words.txt")
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .collect()
});

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Style {
    pub pct_function: Option<f64>,
    pub wir_rate: Option<f64>,
    pub sie_rate: Option<f64>,
    pub question_rate: Option<f64>,
    pub exclaim_rate: Option<f64>,
}

fn is_wir(lower: &str) -> bool {
    matches!(lower, "wir" | "uns") || lower.starts_with("unser") || lower.starts_with("unsre")
}

fn is_formal_address(w: &str) -> bool {
    matches!(w, "Sie" | "Ihnen" | "Ihr" | "Ihre" | "Ihren" | "Ihrem" | "Ihrer" | "Ihres")
}

/// Per-speech style rates. `None` for texts without words.
pub fn style(text_: &str) -> Style {
    let ws = text::normalized_words(text_);
    let n = ws.len();
    if n == 0 {
        return Style::default();
    }
    let per_k = |c: usize| Some(1000.0 * c as f64 / n as f64);
    let mut func = 0;
    let mut wir = 0;
    let mut sie = 0;
    for w in &ws {
        let l = w.to_lowercase();
        if FUNCTION_WORDS.contains(l.as_str()) {
            func += 1;
        }
        if is_wir(&l) {
            wir += 1;
        }
        // Capitalised "Sie/Ihr…" is formal address, except sentence-initially where it may be
        // "sie" (they/she); those are counted too — the bias is the same for all parties.
        if is_formal_address(w) {
            sie += 1;
        }
    }
    Style {
        pct_function: Some(100.0 * func as f64 / n as f64),
        wir_rate: per_k(wir),
        sie_rate: per_k(sie),
        question_rate: per_k(text_.matches('?').count()),
        exclaim_rate: per_k(text_.matches('!').count()),
    }
}

/// Fingerprint of a WP's preferred-source speeches: changes when speeches are added/edited.
fn wp_fingerprint(conn: &Connection, wp: i64) -> Result<String> {
    Ok(conn.query_row(
        &format!(
            "SELECT COUNT(*) || ':' || COALESCE(SUM(LENGTH(s.text)), 0) FROM speech s
             WHERE s.wahlperiode = ?1 AND {PREFERRED}"
        ),
        [wp],
        |r| r.get(0),
    )?)
}

/// Speeches counted in the frequency base: preferred source (XML over Zenodo), no chair text.
const PREFERRED: &str = "s.chair_suspect = 0 AND (s.source = 'bt-xml' OR NOT EXISTS (
      SELECT 1 FROM speech x WHERE x.rede_id = s.rede_id AND x.source = 'bt-xml'))";

/// Second pass of `analyze`: per Wahlperiode, count lowercased word forms over all preferred
/// speeches and store each speech's rare-word share in `metrics.pct_rare`. A WP is redone when
/// its fingerprint changed or some of its metric rows lack the value (e.g. recomputed rows).
pub fn compute_rare(conn: &mut Connection, metrics_version: i64) -> Result<usize> {
    let wps: Vec<i64> = conn
        .prepare("SELECT DISTINCT wahlperiode FROM speech ORDER BY 1")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut total = 0;
    for wp in wps {
        let fp = format!("{RARE_VERSION}/{metrics_version}/{}", wp_fingerprint(conn, wp)?);
        let stored: Option<String> = conn
            .query_row("SELECT fingerprint FROM rare_state WHERE wahlperiode = ?1", [wp], |r| r.get(0))
            .ok();
        let missing: i64 = conn.query_row(
            "SELECT COUNT(*) FROM speech s JOIN metrics m ON m.speech_id = s.id
             WHERE s.wahlperiode = ?1 AND m.pct_rare IS NULL AND m.n_tokens > 0",
            [wp],
            |r| r.get(0),
        )?;
        if stored.as_deref() == Some(fp.as_str()) && missing == 0 {
            continue;
        }
        let start = Instant::now();
        let rows: Vec<(String, String, bool)> = conn
            .prepare(&format!(
                "SELECT s.id, s.text, {PREFERRED} FROM speech s WHERE s.wahlperiode = ?1"
            ))?
            .query_map([wp], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let lowered: Vec<Vec<String>> = rows
            .par_iter()
            .map(|(_, t, _)| text::normalized_words(t).iter().map(|w| w.to_lowercase()).collect())
            .collect();
        let freq: HashMap<&str, u32> = rows
            .iter()
            .zip(&lowered)
            .filter(|((_, _, pref), _)| *pref)
            .flat_map(|(_, ws)| ws.iter().map(String::as_str))
            .fold(HashMap::new(), |mut m, w| {
                *m.entry(w).or_default() += 1;
                m
            });
        let shares: Vec<Option<f64>> = lowered
            .par_iter()
            .map(|ws| {
                (!ws.is_empty()).then(|| {
                    // Forms of non-preferred duplicates may be absent from `freq` → rare.
                    let rare = ws
                        .iter()
                        .filter(|w| freq.get(w.as_str()).copied().unwrap_or(0) <= RARE_MAX)
                        .count();
                    100.0 * rare as f64 / ws.len() as f64
                })
            })
            .collect();
        let tx = conn.transaction()?;
        {
            let mut up = tx.prepare_cached("UPDATE metrics SET pct_rare = ?2 WHERE speech_id = ?1")?;
            for ((id, _, _), s) in rows.iter().zip(&shares) {
                up.execute(params![id, s])?;
            }
            tx.execute(
                "INSERT OR REPLACE INTO rare_state (wahlperiode, fingerprint) VALUES (?1, ?2)",
                params![wp, fp],
            )?;
        }
        tx.commit()?;
        total += rows.len();
        eprintln!(
            "  rare words WP {wp}: {} speeches, {} forms in {:.1}s",
            rows.len(),
            freq.len(),
            start.elapsed().as_secs_f64()
        );
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_words_loaded() {
        assert!(FUNCTION_WORDS.contains("der"));
        assert!(FUNCTION_WORDS.contains("über"));
        assert!(!FUNCTION_WORDS.contains("#"));
        assert!(!FUNCTION_WORDS.contains("regierung"));
    }

    #[test]
    fn style_rates() {
        let s = style("Wir haben unsere Arbeit gemacht. Haben Sie das gelesen? Nein!");
        // 10 words: wir haben unsere arbeit gemacht haben sie das gelesen nein
        // function: wir haben unsere haben sie das nein = 7
        assert!((s.pct_function.unwrap() - 70.0).abs() < 1e-9);
        assert!((s.wir_rate.unwrap() - 200.0).abs() < 1e-9);
        assert!((s.sie_rate.unwrap() - 100.0).abs() < 1e-9);
        assert!((s.question_rate.unwrap() - 100.0).abs() < 1e-9);
        assert!((s.exclaim_rate.unwrap() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn lowercase_sie_is_not_address() {
        let s = style("Die Bürger wissen, dass sie betrogen werden.");
        assert_eq!(s.sie_rate, Some(0.0));
    }

    #[test]
    fn empty_text() {
        assert_eq!(style("123 ..."), Style::default());
    }
}

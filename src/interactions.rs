//! Interaction matrix from interjection comments: which party applauds / heckles /
//! laughs at whom, normalized per 100 speeches of the receiving party.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params_from_iter};

use crate::analyze::{SummaryOptions, population_where};
use crate::comments::{self, Kind};

const KINDS: &[(Kind, &str)] = &[
    (Kind::Applause, "applause"),
    (Kind::Heckle, "heckle"),
    (Kind::Laughter, "laughter"),
    (Kind::Amusement, "amusement"),
    (Kind::Objection, "objection"),
    (Kind::Agreement, "agreement"),
];

fn kind_name(k: Kind) -> Option<&'static str> {
    KINDS.iter().find(|(kk, _)| *kk == k).map(|(_, n)| *n)
}

#[derive(Default, Clone, Copy)]
pub struct Cell {
    /// Events where the whole Fraktion reacted ("Beifall bei der SPD").
    pub whole: u64,
    /// Events by individual members / "Abgeordneten der …".
    pub partial: u64,
}

pub struct Interactions {
    /// (wp, kind, from party, to party) → counts
    pub cells: BTreeMap<(u16, &'static str, String, String), Cell>,
    /// (wp, party) → number of speeches in the population
    pub speeches: BTreeMap<(u16, String), u64>,
    pub events_total: u64,
    pub events_other: u64,
}

pub fn compute(conn: &Connection, pop: &SummaryOptions) -> Result<Interactions> {
    let sql = format!(
        "SELECT s.id, s.wahlperiode, s.party, c.text, s.date
         FROM speech s JOIN metrics m ON m.speech_id = s.id
         LEFT JOIN comment c ON c.speech_id = s.id
         WHERE {} ORDER BY s.id, c.seq",
        population_where(pop)
    );
    let mut res = Interactions {
        cells: BTreeMap::new(),
        speeches: BTreeMap::new(),
        events_total: 0,
        events_other: 0,
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(pop.wahlperioden.iter()))?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(0)?;
        let wp: u16 = r.get(1)?;
        let to: String = r.get(2)?;
        if seen.insert(id) {
            *res.speeches.entry((wp, to.clone())).or_default() += 1;
        }
        let Some(text): Option<String> = r.get(3)? else { continue };
        for ev in comments::parse(&text) {
            res.events_total += 1;
            let Some(kind) = kind_name(ev.kind) else {
                res.events_other += 1;
                continue;
            };
            let date: String = r.get(4)?;
            let from_parties: Vec<&str> = ev
                .parties
                .iter()
                .flat_map(|p| {
                    if *p == comments::COALITION { coalition_on(&date) } else { vec![era_label(p, wp)] }
                })
                .collect();
            for from in from_parties {
                let cell = res
                    .cells
                    .entry((wp, kind, from.to_string(), to.clone()))
                    .or_default();
                if ev.partial {
                    cell.partial += 1;
                } else {
                    cell.whole += 1;
                }
            }
        }
    }
    Ok(res)
}

static COALITIONS: std::sync::LazyLock<Vec<(String, String, Vec<&'static str>)>> =
    std::sync::LazyLock::new(|| {
        include_str!("../config/coalitions.csv")
            .lines()
            .skip(1)
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .map(|l| {
                let mut f = l.splitn(3, ',');
                let from = f.next().unwrap_or_default().to_string();
                let to = f.next().unwrap_or_default().to_string();
                let parties = f.next().unwrap_or_default().trim().split('|').collect();
                (from, to, parties)
            })
            .collect()
    });

/// Governing parties on an ISO date (config/coalitions.csv).
fn coalition_on(date: &str) -> Vec<&'static str> {
    COALITIONS
        .iter()
        .find(|(f, t, _)| f.as_str() <= date && date <= t.as_str())
        .map(|(_, _, p)| p.clone())
        .unwrap_or_default()
}

/// Comments name parties by their current canonical label; speeches carry the label of their
/// Wahlperiode. Map the former to the latter for the party families that were renamed.
fn era_label(party: &str, wp: u16) -> &str {
    match (party, wp) {
        ("BÜNDNIS 90/DIE GRÜNEN", 10 | 11) => "GRÜNE",
        ("BÜNDNIS 90/GRÜNE", 12..) => "BÜNDNIS 90/DIE GRÜNEN",
        ("DIE LINKE" | "PDS", 12) => "PDS/Linke Liste",
        ("DIE LINKE" | "PDS/Linke Liste", 11 | 13..=15) => "PDS",
        ("PDS" | "PDS/Linke Liste", 16..) => "DIE LINKE",
        _ => party,
    }
}

pub fn write_csv(path: &Path, it: &Interactions) -> Result<()> {
    let mut w = csv::Writer::from_path(path).with_context(|| format!("writing {}", path.display()))?;
    w.write_record([
        "wahlperiode", "kind", "from_party", "to_party", "events_whole", "events_partial",
        "to_speeches", "per_100_speeches",
    ])?;
    for ((wp, kind, from, to), c) in &it.cells {
        let n = it.speeches.get(&(*wp, to.clone())).copied().unwrap_or(0);
        let rate = if n > 0 { (c.whole + c.partial) as f64 * 100.0 / n as f64 } else { f64::NAN };
        w.write_record([
            wp.to_string(),
            kind.to_string(),
            from.clone(),
            to.clone(),
            c.whole.to_string(),
            c.partial.to_string(),
            n.to_string(),
            format!("{rate:.2}"),
        ])?;
    }
    w.flush()?;
    Ok(())
}

fn short(p: &str) -> &str {
    match p {
        "BÜNDNIS 90/DIE GRÜNEN" => "GRÜNE",
        "DIE LINKE" => "LINKE",
        "fraktionslos" => "fr.los",
        other => other,
    }
}

/// Print one matrix per WP for `kind`: rows = reacting party, columns = speaker's party,
/// cells = events per 100 speeches of the column party.
pub fn print_matrix(it: &Interactions, kind: &str, min_speeches: u64) {
    let mut out = std::io::stdout().lock();
    let wps: BTreeSet<u16> = it.speeches.keys().map(|(wp, _)| *wp).collect();
    for wp in wps {
        let parties: Vec<&String> = it
            .speeches
            .iter()
            .filter(|((w, _), n)| *w == wp && **n >= min_speeches)
            .map(|((_, p), _)| p)
            .collect();
        let mut m: HashMap<(&str, &str), u64> = HashMap::new();
        for ((w, k, from, to), c) in &it.cells {
            if *w == wp && *k == kind {
                m.insert((from.as_str(), to.as_str()), c.whole + c.partial);
            }
        }
        let _ = writeln!(
            out,
            "\nWP {wp} — {kind} per 100 speeches (rows: reacting party, columns: speaker's party)"
        );
        let _ = write!(out, "{:<8}", "");
        for p in &parties {
            let _ = write!(out, " {:>8}", short(p));
        }
        let _ = writeln!(out);
        for from in &parties {
            let _ = write!(out, "{:<8}", short(from));
            for to in &parties {
                let n = it.speeches[&(wp, (*to).clone())];
                let v = m.get(&(from.as_str(), to.as_str())).copied().unwrap_or(0);
                let _ = write!(out, " {:>8.1}", v as f64 * 100.0 / n as f64);
            }
            let _ = writeln!(out);
        }
    }
}

#[cfg(test)]
mod coalition_tests {
    use super::*;

    #[test]
    fn coalitions_by_date() {
        assert_eq!(coalition_on("1950-01-01"), vec!["CDU/CSU", "FDP", "DP"]);
        assert_eq!(coalition_on("1975-05-05"), vec!["SPD", "FDP"]);
        assert_eq!(coalition_on("2026-11-26"), vec!["CDU/CSU", "SPD"]);
        assert!(coalition_on("1949-01-01").is_empty());
    }
}

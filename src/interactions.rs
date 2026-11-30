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
        "SELECT s.id, s.wahlperiode, {}, c.text, s.date
         FROM speech s JOIN metrics m ON m.speech_id = s.id
         LEFT JOIN comment c ON c.speech_id = s.id
         WHERE {} ORDER BY s.id, c.seq",
        crate::analyze::group_expr(pop),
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
            let mut from_parties: Vec<&str> = ev
                .parties
                .iter()
                .flat_map(|p| {
                    if *p == comments::COALITION { coalition_on(&date) } else { vec![era_label(p, wp)] }
                })
                .collect();
            if pop.by_bloc {
                // One event counts once per bloc ("Beifall bei der CDU/CSU und der SPD" = once Regierung).
                let mut blocs: Vec<&str> = from_parties.iter().filter_map(|p| bloc_on(p, &date)).collect();
                blocs.dedup();
                blocs.sort_unstable();
                blocs.dedup();
                from_parties = blocs;
            }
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

pub const GOV: &str = "Regierung";
pub const OPP: &str = "Opposition";

/// Bloc of a party on an ISO date: `GOV` (governing party), `OPP`, or None for groups outside
/// the comparison (fraktionslos, unknown labels without a Fraktion).
pub fn bloc_on(party: &str, date: &str) -> Option<&'static str> {
    if party == "fraktionslos" || party.is_empty() {
        return None;
    }
    Some(if coalition_on(date).contains(&party) { GOV } else { OPP })
}

/// SQL expression (alias `s` = speech) for the bloc of a speech on its date, from
/// config/coalitions.csv; NULL for fraktionslos. Same logic as `bloc_on`.
pub fn bloc_sql() -> String {
    let q = |x: &str| format!("'{}'", x.replace('\'', "''"));
    let arms: Vec<String> = COALITIONS
        .iter()
        .map(|(f, t, ps)| format!("(s.date BETWEEN {} AND {} AND s.party IN ({}))", q(f), q(t), ps.iter().map(|p| q(p)).collect::<Vec<_>>().join(",")))
        .collect();
    format!("(CASE WHEN s.party = 'fraktionslos' THEN NULL WHEN {} THEN '{GOV}' ELSE '{OPP}' END)", arms.join(" OR "))
}

/// Governing parties on an ISO date (config/coalitions.csv).
fn coalition_on(date: &str) -> Vec<&'static str> {
    COALITIONS
        .iter()
        .find(|(f, t, _)| f.as_str() <= date && date <= t.as_str())
        .map(|(_, _, p)| p.clone())
        .unwrap_or_default()
}

/// Days since 1970-01-01 for an ISO date (yyyy-mm-dd); None if malformed.
fn days(date: &str) -> Option<i64> {
    let mut it = date.get(..10)?.split('-');
    let (y, m, d): (i64, i64, i64) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// A party's time in the federal government within a period.
pub struct GovSpell {
    pub party: &'static str,
    /// First and last day in government, clipped to the period.
    pub from: String,
    pub to: String,
    /// Share of the period's days spent in government.
    pub share: f64,
}

/// Governing parties between two ISO dates (inclusive), from config/coalitions.csv.
pub fn government(first: &str, last: &str) -> Vec<GovSpell> {
    let (Some(a), Some(b)) = (days(first), days(last)) else { return vec![] };
    let total = (b - a + 1).max(1) as f64;
    let mut acc: BTreeMap<&'static str, (i64, i64, i64)> = BTreeMap::new(); // party → (from, to, days)
    for (f, t, parties) in COALITIONS.iter() {
        let (Some(cf), Some(ct)) = (days(f), days(t)) else { continue };
        let (lo, hi) = (cf.max(a), ct.min(b));
        if lo > hi {
            continue;
        }
        for p in parties {
            let e = acc.entry(p).or_insert((lo, hi, 0));
            e.0 = e.0.min(lo);
            e.1 = e.1.max(hi);
            e.2 += hi - lo + 1;
        }
    }
    let iso = |d: i64| {
        // inverse of `days` (civil from days)
        let z = d + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let dd = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        format!("{:04}-{m:02}-{dd:02}", yoe + era * 400 + i64::from(m <= 2))
    };
    acc.into_iter()
        .map(|(party, (f, t, n))| GovSpell { party, from: iso(f), to: iso(t), share: n as f64 / total })
        .collect()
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
    fn government_spells() {
        // WP 20: Ampel until the FDP left (2024-11-07), caretaker CDU/CSU+SPD before 2021-12-08.
        let g = government("2021-10-26", "2025-03-25");
        let get = |p: &str| g.iter().find(|s| s.party == p).map(|s| (s.share, s.from.clone(), s.to.clone()));
        let (spd, ..) = get("SPD").unwrap();
        assert!(spd > 0.99);
        let (fdp, _, to) = get("FDP").unwrap();
        assert!(fdp > 0.8 && fdp < 0.9 && to == "2024-11-07");
        let (union, ..) = get("CDU/CSU").unwrap();
        assert!(union < 0.05);
        assert_eq!(days("1970-01-01"), Some(0));
        assert_eq!(days("2000-03-01"), Some(11017));
    }

    #[test]
    fn bloc_sql_matches_bloc_on() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE speech (party TEXT, date TEXT)").unwrap();
        let cases = [("FDP", "2023-05-10"), ("FDP", "2025-01-10"), ("SPD", "2025-06-01"), ("AfD", "2025-06-01"),
                     ("CDU/CSU", "1983-03-30"), ("DP", "1951-01-01"), ("fraktionslos", "2023-05-10")];
        for (p, d) in cases {
            let got: Option<String> = c
                .query_row(&format!("SELECT {} FROM (SELECT ?1 AS party, ?2 AS date) s", bloc_sql()), [p, d], |r| r.get(0))
                .unwrap();
            assert_eq!(got.as_deref(), bloc_on(p, d), "{p} {d}");
        }
    }

    #[test]
    fn bloc_by_date() {
        assert_eq!(bloc_on("FDP", "2023-05-10"), Some(GOV));
        assert_eq!(bloc_on("FDP", "2025-01-10"), Some(OPP));
        assert_eq!(bloc_on("fraktionslos", "2023-05-10"), None);
    }

    #[test]
    fn coalitions_by_date() {
        assert_eq!(coalition_on("1950-01-01"), vec!["CDU/CSU", "FDP", "DP"]);
        assert_eq!(coalition_on("1975-05-05"), vec!["SPD", "FDP"]);
        assert_eq!(coalition_on("2026-11-26"), vec!["CDU/CSU", "SPD"]);
        assert!(coalition_on("1949-01-01").is_empty());
    }
}

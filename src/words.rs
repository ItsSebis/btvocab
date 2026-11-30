//! Distinctive vocabulary per party: weighted log-odds with informative Dirichlet prior
//! (Monroe et al. 2008), each party vs. all other parties of the same Wahlperiode.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, params_from_iter};

use crate::analyze::{SummaryOptions, population_where};
use crate::stats::{WordScore, log_odds, top_words};
use crate::text::normalized_words;

pub struct WordsOptions {
    pub top_n: usize,
    /// Minimum combined (group + rest) count for a word to be listed.
    pub min_count: u64,
    /// Total pseudo-count of the prior (alpha0). Larger = more shrinkage of rare words.
    pub prior_scale: f64,
}

type Counts = HashMap<String, u64>;

pub struct PartyWords {
    pub wp: u16,
    pub party: String,
    pub tokens: u64,
    pub scores: Vec<WordScore>,
}

fn count_texts(texts: &[String]) -> Counts {
    texts
        .par_iter()
        .fold(Counts::new, |mut acc, t| {
            for w in normalized_words(t) {
                *acc.entry(w.to_lowercase()).or_default() += 1;
            }
            acc
        })
        .reduce(Counts::new, |a, b| if a.len() >= b.len() { merge(a, b) } else { merge(b, a) })
}

fn merge(mut a: Counts, b: Counts) -> Counts {
    for (k, v) in b {
        *a.entry(k).or_default() += v;
    }
    a
}

pub fn distinctive(conn: &Connection, pop: &SummaryOptions, o: &WordsOptions) -> Result<Vec<PartyWords>> {
    let sql = format!(
        "SELECT s.wahlperiode, {}, s.text FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {}",
        crate::analyze::group_expr(pop),
        population_where(pop)
    );
    let mut groups: BTreeMap<(u16, String), Vec<String>> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(pop.wahlperioden.iter()))?;
        while let Some(r) = rows.next()? {
            groups
                .entry((r.get(0)?, r.get(1)?))
                .or_default()
                .push(r.get(2)?);
        }
    }
    let counts: Vec<((u16, String), Counts)> = groups
        .into_iter()
        .map(|(k, texts)| (k, count_texts(&texts)))
        .collect();

    let mut wp_totals: BTreeMap<u16, Counts> = BTreeMap::new();
    for ((wp, _), c) in &counts {
        let tot = wp_totals.entry(*wp).or_default();
        for (w, n) in c {
            *tot.entry(w.clone()).or_default() += n;
        }
    }

    let out = counts
        .par_iter()
        .map(|((wp, party), group)| {
            let total = &wp_totals[wp];
            let rest: Counts = total
                .iter()
                .map(|(w, n)| (w.clone(), n - group.get(w).copied().unwrap_or(0)))
                .filter(|(_, n)| *n > 0)
                .collect();
            PartyWords {
                wp: *wp,
                party: party.clone(),
                tokens: group.values().sum(),
                scores: log_odds(group, &rest, total, o.prior_scale),
            }
        })
        .collect();
    Ok(out)
}

pub fn write_csv(path: &Path, results: &[PartyWords], o: &WordsOptions) -> Result<()> {
    let mut w = csv::Writer::from_path(path).with_context(|| format!("writing {}", path.display()))?;
    w.write_record([
        "wahlperiode", "party", "direction", "rank", "word", "zeta", "delta", "count_party", "count_rest",
    ])?;
    for r in results {
        let (top, bottom) = top_words(&r.scores, o.top_n, o.min_count);
        for (dir, list) in [("over", top), ("under", bottom)] {
            for (i, s) in list.iter().enumerate() {
                w.write_record([
                    r.wp.to_string(),
                    r.party.clone(),
                    dir.to_string(),
                    (i + 1).to_string(),
                    s.word.clone(),
                    format!("{:.3}", s.zeta),
                    format!("{:.4}", s.delta),
                    s.count_group.to_string(),
                    s.count_rest.to_string(),
                ])?;
            }
        }
    }
    w.flush()?;
    Ok(())
}

pub fn print(results: &[PartyWords], o: &WordsOptions, show: usize, min_tokens: u64) {
    let mut last_wp = None;
    for r in results.iter().filter(|r| r.tokens >= min_tokens) {
        if last_wp != Some(r.wp) {
            println!("\nWP {} — most over-represented words per party (vs. other parties)", r.wp);
            last_wp = Some(r.wp);
        }
        let (top, _) = top_words(&r.scores, show, o.min_count);
        let list: Vec<&str> = top.iter().map(|s| s.word.as_str()).collect();
        println!("{:<22} {}", r.party, list.join(", "));
    }
}

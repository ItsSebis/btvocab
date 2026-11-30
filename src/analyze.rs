//! `analyze`: per-speech metrics (incremental, resumable) and party summaries.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result};
use rayon::prelude::*;
use rusqlite::{Connection, params, params_from_iter};

use crate::metrics::{SpeechMetrics, speech_metrics};
use crate::stats;
use crate::style;
use crate::text::Stemmer;

/// Bump when any metric algorithm changes; rows with an older version get recomputed.
pub const METRICS_VERSION: i64 = 4; // 2: gendered forms as one token; 3: style metrics; 4: spelling/OCR normalisation

const BATCH: usize = 2_000;

/// Compute metrics for every speech that has no row of the current version.
/// Commits per batch, so an interrupted run resumes where it stopped.
pub fn compute(conn: &mut Connection) -> Result<usize> {
    let todo: i64 = conn.query_row(
        "SELECT COUNT(*) FROM speech s LEFT JOIN metrics m ON m.speech_id = s.id
         WHERE m.speech_id IS NULL OR m.version <> ?1",
        [METRICS_VERSION],
        |r| r.get(0),
    )?;
    if todo == 0 {
        eprintln!("metrics up to date");
        style::compute_rare(conn, METRICS_VERSION)?;
        crate::emotion::compute(conn)?;
        return Ok(0);
    }
    eprintln!("computing metrics for {todo} speeches…");
    let start = Instant::now();
    let mut done = 0usize;
    loop {
        let batch: Vec<(String, String)> = {
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.text FROM speech s LEFT JOIN metrics m ON m.speech_id = s.id
                 WHERE m.speech_id IS NULL OR m.version <> ?1 LIMIT ?2",
            )?;
            stmt.query_map(params![METRICS_VERSION, BATCH as i64], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        if batch.is_empty() {
            break;
        }
        let results: Vec<(String, SpeechMetrics, style::Style)> = batch
            .into_par_iter()
            .map_init(Stemmer::new, |st, (id, text)| {
                let m = speech_metrics(&text, st);
                (id, m, style::style(&text))
            })
            .collect();
        let tx = conn.transaction()?;
        {
            let mut ins = tx.prepare_cached(
                "INSERT OR REPLACE INTO metrics (speech_id, version, n_tokens, n_types, ttr, mtld, hdd,
                    sentences, avg_sentence_len, avg_word_len, avg_syllables, pct_long_words,
                    pct_polysyllabic, flesch_amstad, wstf1, pct_function, wir_rate, sie_rate,
                    question_rate, exclaim_rate, pct_rare)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                         ?16, ?17, ?18, ?19, ?20, NULL)",
            )?;
            for (id, m, sty) in &results {
                let r = m.readability.as_ref();
                ins.execute(params![
                    id,
                    METRICS_VERSION,
                    m.n_tokens as i64,
                    m.n_types as i64,
                    m.ttr,
                    m.mtld,
                    m.hdd,
                    r.map(|r| r.sentences as i64),
                    r.map(|r| r.avg_sentence_len),
                    r.map(|r| r.avg_word_len),
                    r.map(|r| r.avg_syllables_per_word),
                    r.map(|r| r.pct_long_words),
                    r.map(|r| r.pct_polysyllabic),
                    r.map(|r| r.flesch_amstad),
                    r.map(|r| r.wstf1),
                    sty.pct_function,
                    sty.wir_rate,
                    sty.sie_rate,
                    sty.question_rate,
                    sty.exclaim_rate,
                ])?;
            }
        }
        tx.commit()?;
        done += results.len();
        eprintln!(
            "  {done}/{todo} ({:.0}/s)",
            done as f64 / start.elapsed().as_secs_f64()
        );
    }
    eprintln!("metrics done in {:.1}s", start.elapsed().as_secs_f64());
    style::compute_rare(conn, METRICS_VERSION)?;
    crate::emotion::compute(conn)?;
    Ok(done)
}

#[derive(Clone)]
pub struct SummaryOptions {
    pub wahlperioden: Vec<u16>,
    pub min_tokens: u32,
    /// Exclude speeches given in a government role (Minister, Staatssekretär, …).
    pub exclude_government: bool,
    /// Groups with fewer speakers are written to CSV but hidden in the console table.
    pub min_speakers: usize,
    pub bootstrap_iters: usize,
    /// Group by bloc (Regierung / Opposition on the speech date) instead of party.
    pub by_bloc: bool,
}

/// SQL expression for the analysis group: the party, or the bloc when `o.by_bloc`.
pub fn group_expr(o: &SummaryOptions) -> String {
    if o.by_bloc { crate::interactions::bloc_sql() } else { "s.party".to_string() }
}

/// Metric columns summarized per group: (column in `metrics`, display name, decimals).
pub const SUMMARY_METRICS: &[(&str, &str, usize)] = &[
    ("mtld", "MTLD", 1),
    ("hdd", "HD-D", 3),
    ("flesch_amstad", "Flesch-DE", 1),
    ("wstf1", "WSTF", 2),
    ("avg_sentence_len", "words/sent", 1),
    ("pct_long_words", "%long", 1),
    ("pct_function", "%function", 1),
    ("wir_rate", "wir/1k", 1),
    ("sie_rate", "Sie/1k", 1),
    ("pct_rare", "%rare", 2),
    ("question_rate", "?/1k", 1),
    ("exclaim_rate", "!/1k", 1),
    ("emo_negative", "neg/1k", 1),
    ("emo_positive", "pos/1k", 1),
    ("anger", "anger/1k", 1),
    ("fear", "fear/1k", 1),
    ("disgust", "disgust/1k", 1),
    ("sadness", "sad/1k", 1),
    ("joy", "joy/1k", 1),
    ("enthusiasm", "enth/1k", 1),
    ("pride", "pride/1k", 1),
    ("hope", "hope/1k", 1),
];

/// SQL expression for a summary metric: ed8 emotions live in `metrics_emotion` (alias `e`).
fn metric_column(key: &str) -> String {
    let emo = key.starts_with("emo_") || crate::emotion::EMOTIONS.contains(&key);
    format!("{}.{key}", if emo { "e" } else { "m" })
}

/// Groups that are not parties and never enter the comparison.
pub const NON_PARTY_GROUPS: &[&str] = &[
    "Regierung (ohne Fraktion)",
    "sonstige",
    "Bundesrat",
    "Präsidium",
    "parteilos",
];

struct Row {
    wp: u16,
    party: String,
    speaker: String,
    is_gov: bool,
    n_tokens: i64,
    values: Vec<Option<f64>>,
}

pub struct GroupSummary {
    pub wp: u16,
    pub party: String,
    pub speeches: usize,
    pub speakers: usize,
    pub tokens: i64,
    pub median_tokens: f64,
    pub gov_share: f64,
    /// Per metric: speaker-level mean with bootstrap CI (None if no values).
    pub metrics: Vec<Option<stats::BootstrapCi>>,
}

/// SQL condition selecting the comparison population (aliases: `s` speech, `m` metrics).
/// Contains one `?` per entry of `o.wahlperioden`; bind them in order.
pub fn population_where(o: &SummaryOptions) -> String {
    let wp_filter = if o.wahlperioden.is_empty() {
        String::new()
    } else {
        format!(
            "AND s.wahlperiode IN ({})",
            vec!["?"; o.wahlperioden.len()].join(",")
        )
    };
    let non_party = NON_PARTY_GROUPS
        .iter()
        .map(|g| format!("'{g}'"))
        .collect::<Vec<_>>()
        .join(",");
    let gov_filter = if o.exclude_government {
        "AND s.role_kind IS NULL"
    } else {
        "AND (s.role_kind IS NULL OR s.role_kind = 'regierung')"
    };
    let bloc_filter = if o.by_bloc { format!("AND {} IS NOT NULL", crate::interactions::bloc_sql()) } else { String::new() };
    format!(
        "m.version = {METRICS_VERSION} AND s.chair_suspect = 0
           AND (s.source = 'bt-xml' OR NOT EXISTS (
                SELECT 1 FROM speech x WHERE x.rede_id = s.rede_id AND x.source = 'bt-xml'))
           AND m.n_tokens >= {} AND s.party IS NOT NULL AND s.party NOT IN ({non_party})
           {gov_filter} {wp_filter} {bloc_filter}",
        o.min_tokens
    )
}

fn load_rows(conn: &Connection, o: &SummaryOptions) -> Result<Vec<Row>> {
    let cols: Vec<String> = SUMMARY_METRICS
        .iter()
        .map(|(c, _, _)| metric_column(c))
        .collect();
    let sql = format!(
        "SELECT s.wahlperiode, {}, COALESCE(s.speaker_id, s.speaker_name, s.id),
                s.role_kind = 'regierung', m.n_tokens, {}
         FROM speech s JOIN metrics m ON m.speech_id = s.id
              LEFT JOIN metrics_emotion e ON e.speech_id = s.id AND e.version = {}
         WHERE {}",
        group_expr(o),
        cols.join(", "),
        crate::emotion::EMOTION_VERSION,
        population_where(o)
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params_from_iter(o.wahlperioden.iter()), |r| {
            let values = (0..SUMMARY_METRICS.len())
                .map(|i| r.get::<_, Option<f64>>(5 + i))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(Row {
                wp: r.get(0)?,
                party: r.get(1)?,
                speaker: r.get(2)?,
                is_gov: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
                n_tokens: r.get(4)?,
                values,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn summarize(conn: &Connection, o: &SummaryOptions) -> Result<Vec<GroupSummary>> {
    let rows = load_rows(conn, o)?;
    let mut groups: BTreeMap<(u16, String), Vec<&Row>> = BTreeMap::new();
    for r in &rows {
        groups.entry((r.wp, r.party.clone())).or_default().push(r);
    }
    let out = groups
        .into_par_iter()
        .map(|((wp, party), rs)| {
            let mut lens: Vec<f64> = rs.iter().map(|r| r.n_tokens as f64).collect();
            let speakers: std::collections::HashSet<&str> =
                rs.iter().map(|r| r.speaker.as_str()).collect();
            let metrics = (0..SUMMARY_METRICS.len())
                .map(|i| {
                    let obs: Vec<(&str, f64)> = rs
                        .iter()
                        .filter_map(|r| r.values[i].map(|v| (r.speaker.as_str(), v)))
                        .collect();
                    stats::speaker_bootstrap(&obs, o.bootstrap_iters, 0.95, 42)
                })
                .collect();
            GroupSummary {
                wp,
                speeches: rs.len(),
                speakers: speakers.len(),
                tokens: rs.iter().map(|r| r.n_tokens).sum(),
                median_tokens: stats::median(&mut lens).unwrap_or(f64::NAN),
                gov_share: rs.iter().filter(|r| r.is_gov).count() as f64 / rs.len() as f64,
                party,
                metrics,
            }
        })
        .collect();
    Ok(out)
}

pub fn write_summary_csv(path: &Path, groups: &[GroupSummary]) -> Result<()> {
    let mut w = csv::Writer::from_path(path).with_context(|| format!("writing {}", path.display()))?;
    let mut header = vec![
        "wahlperiode",
        "party",
        "speeches",
        "speakers",
        "tokens",
        "median_tokens",
        "gov_share",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    for (c, _, _) in SUMMARY_METRICS {
        header.extend([c.to_string(), format!("{c}_lo"), format!("{c}_hi")]);
    }
    w.write_record(&header)?;
    for g in groups {
        let mut rec = vec![
            g.wp.to_string(),
            g.party.clone(),
            g.speeches.to_string(),
            g.speakers.to_string(),
            g.tokens.to_string(),
            format!("{:.0}", g.median_tokens),
            format!("{:.4}", g.gov_share),
        ];
        for m in &g.metrics {
            match m {
                Some(ci) => rec.extend([
                    format!("{:.4}", ci.estimate),
                    format!("{:.4}", ci.lo),
                    format!("{:.4}", ci.hi),
                ]),
                None => rec.extend([String::new(), String::new(), String::new()]),
            }
        }
        w.write_record(&rec)?;
    }
    w.flush()?;
    Ok(())
}

pub fn print_summary(groups: &[GroupSummary], o: &SummaryOptions) {
    let mut out = std::io::stdout().lock();
    let mut wps: Vec<u16> = groups.iter().map(|g| g.wp).collect();
    wps.dedup();
    for wp in wps {
        let _ = writeln!(
            out,
            "\nWP {wp}  (speaker-level means, 95% speaker-bootstrap CI; speeches ≥ {} tokens{})",
            o.min_tokens,
            if o.exclude_government { ", MPs only" } else { "" }
        );
        let _ = write!(
            out,
            "{:<22} {:>6} {:>5} {:>6} {:>5}",
            "party", "speech", "spkr", "medlen", "gov%"
        );
        for (_, name, _) in SUMMARY_METRICS {
            let _ = write!(out, " {name:>20}");
        }
        let _ = writeln!(out);
        let mut gs: Vec<&GroupSummary> = groups
            .iter()
            .filter(|g| g.wp == wp && g.speakers >= o.min_speakers)
            .collect();
        // Sort by MTLD estimate, descending.
        gs.sort_by(|a, b| {
            let k = |g: &GroupSummary| g.metrics[0].as_ref().map_or(f64::NEG_INFINITY, |c| c.estimate);
            k(b).total_cmp(&k(a))
        });
        for g in gs {
            let _ = write!(
                out,
                "{:<22} {:>6} {:>5} {:>6.0} {:>5.1}",
                truncate(&g.party, 22),
                g.speeches,
                g.speakers,
                g.median_tokens,
                g.gov_share * 100.0
            );
            for (m, (_, _, d)) in g.metrics.iter().zip(SUMMARY_METRICS) {
                let cell = match m {
                    Some(ci) => format!("{:.d$} [{:.d$}–{:.d$}]", ci.estimate, ci.lo, ci.hi, d = *d),
                    None => "–".into(),
                };
                let _ = write!(out, " {cell:>20}");
            }
            let _ = writeln!(out);
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n - 1).chain(std::iter::once('…')).collect()
    }
}

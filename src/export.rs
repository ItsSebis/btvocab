//! `export`: write the website's data files (JSON + CSV downloads) into `<out>/data/`.
//! Contract consumed by `web/app.js` — see docs/website.md.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::analyze::{self, GroupSummary, SUMMARY_METRICS, SummaryOptions};
use crate::interactions;
use crate::stats::top_words;
use crate::words::{self, WordsOptions};

/// Display order of parties (left→right-ish seating is a political statement; we use a
/// neutral fixed order: largest historical Fraktionen first, small groups last).
pub const PARTY_ORDER: &[&str] = &[
    "CDU/CSU",
    "SPD",
    "AfD",
    "FDP",
    "BÜNDNIS 90/DIE GRÜNEN",
    "DIE LINKE",
    "PDS",
    "PDS/Linke Liste",
    "GRÜNE",
    "BÜNDNIS 90/GRÜNE",
    "BSW",
    // early Bundestag (WP 1–5)
    "DP",
    "DP/DPB",
    "BP",
    "Z",
    "FU",
    "KPD",
    "WAV",
    "GB/BHE",
    "BHE-DG",
    "DA",
    "FVP",
    "DRP",
    "NR",
    "SRP",
    "SSW",
    "fraktionslos",
];

fn metric_info() -> Value {
    let desc: BTreeMap<&str, (&str, &str)> = BTreeMap::from([
        ("mtld", ("Lexical diversity (MTLD)", "Average length of word sequences that keep a type-token ratio above 0.72, on word stems. Higher = fewer repetitions (variety of word use, not vocabulary quality). Robust to speech length.")),
        ("hdd", ("Lexical diversity (HD-D)", "Expected share of distinct word stems in a random 42-word sample. Higher = more varied.")),
        ("flesch_amstad", ("Readability (Flesch-Amstad)", "German adaptation of the Flesch reading ease: 180 − words/sentence − 58.5 × syllables/word. Higher = easier to read.")),
        ("wstf1", ("Wiener Sachtextformel", "School grade level of the text (1st Vienna formula). Higher = harder.")),
        ("avg_sentence_len", ("Words per sentence", "Mean sentence length in words.")),
        ("pct_long_words", ("Long words (%)", "Share of words with more than six letters — German compounds push this up.")),
        ("pct_function", ("Function words (%)", "Share of words from closed classes (articles, pronouns, prepositions, conjunctions, auxiliaries, particles; config/function_words.txt).")),
        ("wir_rate", ("\"wir/uns/unser\" per 1,000 words", "First person plural: speaking about one's own side; typical of governing parties.")),
        ("sie_rate", ("\"Sie/Ihnen/Ihr\" per 1,000 words", "Capitalised formal address of others (sentence-initial forms included); typical of opposition.")),
        ("pct_rare", ("Rare words (%)", "Share of tokens whose lowercased form occurs at most 3 times in the whole Wahlperiode. Compare within a WP only.")),
        ("question_rate", ("Questions per 1,000 words", "Question marks per 1,000 words.")),
        ("exclaim_rate", ("Exclamations per 1,000 words", "Exclamation marks per 1,000 words.")),
        ("emo_negative", ("Negative emotions (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): negative emotions words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("emo_positive", ("Positive emotions (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): positive emotions words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("anger", ("Anger (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): anger words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("fear", ("Fear (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): fear words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("disgust", ("Disgust (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): disgust words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("sadness", ("Sadness (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): sadness words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("joy", ("Joy (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): joy words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("enthusiasm", ("Enthusiasm (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): enthusiasm words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("pride", ("Pride (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): pride words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
        ("hope", ("Hope (ed8) per 1,000 words", "ed8 dictionary (Widmann & Wich 2023): hope words per 1,000 words; negated terms (nicht/kein + term) not counted.")),
    ]);
    Value::Array(
        SUMMARY_METRICS
            .iter()
            .map(|(k, short, dec)| {
                let (label, d) = desc.get(k).copied().unwrap_or((short, ""));
                json!({"key": k, "short": short, "label": label, "decimals": dec, "description": d})
            })
            .collect(),
    )
}

fn group_json(g: &GroupSummary) -> Value {
    let mut m = serde_json::Map::new();
    for ((k, _, _), ci) in SUMMARY_METRICS.iter().zip(&g.metrics) {
        if let Some(c) = ci {
            m.insert(
                k.to_string(),
                json!({"est": c.estimate, "lo": c.lo, "hi": c.hi, "n": c.n_speakers}),
            );
        }
    }
    json!({
        "wp": g.wp, "party": g.party, "speeches": g.speeches, "speakers": g.speakers,
        "tokens": g.tokens, "median_tokens": g.median_tokens, "gov_share": g.gov_share,
        "m": m,
    })
}

fn write_json(path: &Path, v: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_vec(v)?).with_context(|| format!("writing {}", path.display()))
}

pub struct ExportOptions {
    pub wahlperioden: Vec<u16>,
    pub bootstrap_iters: usize,
}

pub fn export(conn: &Connection, out: &Path, o: &ExportOptions) -> Result<()> {
    let dir = out.join("data");
    std::fs::create_dir_all(&dir)?;
    let base = SummaryOptions {
        wahlperioden: o.wahlperioden.clone(),
        min_tokens: 50,
        exclude_government: false,
        min_speakers: 0,
        bootstrap_iters: o.bootstrap_iters,
        by_bloc: false,
    };

    // meta.json — coverage per WP.
    let mut cov = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT s.wahlperiode, COUNT(DISTINCT s.session), COUNT(*), MIN(s.date), MAX(s.date),
                    GROUP_CONCAT(DISTINCT s.source)
             FROM speech s
             WHERE s.source = 'bt-xml' OR NOT EXISTS (
                   SELECT 1 FROM speech x WHERE x.rede_id = s.rede_id AND x.source = 'bt-xml')
             GROUP BY s.wahlperiode ORDER BY s.wahlperiode",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(json!({
                "wp": r.get::<_, i64>(0)?, "sessions": r.get::<_, i64>(1)?, "speeches": r.get::<_, i64>(2)?,
                "first_date": r.get::<_, String>(3)?, "last_date": r.get::<_, String>(4)?,
                "sources": r.get::<_, String>(5)?,
            }))
        })?;
        for r in rows {
            let r = r?;
            if o.wahlperioden.is_empty()
                || o.wahlperioden.contains(&(r["wp"].as_i64().unwrap_or(0) as u16))
            {
                cov.push(r);
            }
        }
    }
    // Count interjections only for the preferred version of each speech (XML over Zenodo),
    // within the exported Wahlperioden.
    let wp_cond = if o.wahlperioden.is_empty() {
        String::new()
    } else {
        format!(
            "AND s.wahlperiode IN ({})",
            o.wahlperioden.iter().map(u16::to_string).collect::<Vec<_>>().join(",")
        )
    };
    let comments: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(*) FROM comment c JOIN speech s ON s.id = c.speech_id
             WHERE (s.source = 'bt-xml' OR NOT EXISTS (
                   SELECT 1 FROM speech x WHERE x.rede_id = s.rede_id AND x.source = 'bt-xml'))
               {wp_cond}"
        ),
        [],
        |r| r.get(0),
    )?;
    // Governing parties per WP (dates of the first and last session in the data).
    let mut government = serde_json::Map::new();
    for c in &cov {
        let (Some(f), Some(l)) = (c["first_date"].as_str(), c["last_date"].as_str()) else { continue };
        let spells: Vec<Value> = interactions::government(f, l)
            .into_iter()
            .map(|g| json!({"party": g.party, "from": g.from, "to": g.to, "share": (g.share * 1000.0).round() / 1000.0}))
            .collect();
        government.insert(c["wp"].to_string(), Value::Array(spells));
    }
    write_json(
        &dir.join("meta.json"),
        &json!({
            "generated": crate::fetch::now_iso(),
            "version": env!("CARGO_PKG_VERSION"),
            "coverage": cov,
            "comments": comments,
            "party_order": PARTY_ORDER,
            "government": government,
            "population": {"min_tokens": base.min_tokens, "bootstrap_iters": base.bootstrap_iters, "ci_level": 0.95},
            "sources": [
                {"name": "Deutscher Bundestag — Plenarprotokolle (XML)", "url": "https://www.bundestag.de/services/opendata", "note": "Amtliche Werke (§ 5 UrhG)"},
                {"name": "DIP — Dokumentations- und Informationssystem für Parlamentsmaterialien", "url": "https://dip.bundestag.de", "note": "Daten frei abrufbar unter dip.bundestag.de"},
                {"name": "CPP-BT (Fobbe), Zenodo", "url": "https://doi.org/10.5281/zenodo.18177196", "note": "CC0; cross-check and fallback"}
            ],
        }),
    )?;

    // summary.json — both populations.
    let all = analyze::summarize(conn, &base)?;
    let mps = analyze::summarize(conn, &SummaryOptions { exclude_government: true, ..base.clone() })?;
    // Pooled government vs opposition (bloc on the speech date), same metrics and populations.
    let bloc_all = analyze::summarize(conn, &SummaryOptions { by_bloc: true, ..base.clone() })?;
    let bloc_mps = analyze::summarize(conn, &SummaryOptions { by_bloc: true, exclude_government: true, ..base.clone() })?;
    write_json(
        &dir.join("summary.json"),
        &json!({
            "metrics": metric_info(),
            "populations": {
                "all": all.iter().map(group_json).collect::<Vec<_>>(),
                "mps": mps.iter().map(group_json).collect::<Vec<_>>(),
            },
            "blocs": {
                "all": bloc_all.iter().map(group_json).collect::<Vec<_>>(),
                "mps": bloc_mps.iter().map(group_json).collect::<Vec<_>>(),
            },
        }),
    )?;
    analyze::write_summary_csv(&dir.join("summary.csv"), &all)?;
    analyze::write_summary_csv(&dir.join("summary_mps.csv"), &mps)?;

    // words.json — top distinctive words per WP × party.
    let wo = WordsOptions { top_n: 40, min_count: 50, prior_scale: 10_000.0 };
    let pw = words::distinctive(conn, &base, &wo)?;
    let bw = words::distinctive(conn, &SummaryOptions { by_bloc: true, ..base.clone() }, &wo)?;
    let word_map = |rows: &[words::PartyWords]| {
        let mut wmap: BTreeMap<String, serde_json::Map<String, Value>> = BTreeMap::new();
        for r in rows {
            if r.tokens < 20_000 {
                continue;
            }
            let (over, under) = top_words(&r.scores, wo.top_n, wo.min_count);
            let enc = |v: Vec<&crate::stats::WordScore>| {
                v.iter()
                    .map(|s| json!([s.word, (s.zeta * 100.0).round() / 100.0, s.count_group, s.count_rest]))
                    .collect::<Vec<_>>()
            };
            wmap.entry(r.wp.to_string()).or_default().insert(
                r.party.clone(),
                json!({"tokens": r.tokens, "over": enc(over), "under": enc(under)}),
            );
        }
        wmap
    };
    write_json(
        &dir.join("words.json"),
        &json!({"fields": ["word", "zeta", "count_party", "count_rest"], "wps": word_map(&pw), "blocs": word_map(&bw)}),
    )?;
    words::write_csv(&dir.join("distinctive_words.csv"), &pw, &wo)?;

    // interactions.json — per WP: parties, speeches, cells per kind.
    let it = interactions::compute(conn, &SummaryOptions { min_tokens: 0, ..base.clone() })?;
    let ib = interactions::compute(conn, &SummaryOptions { min_tokens: 0, by_bloc: true, ..base.clone() })?;
    let inter_map = |it: &interactions::Interactions| {
        let mut imap: BTreeMap<String, Value> = BTreeMap::new();
        let wps: Vec<u16> = it.speeches.keys().map(|(w, _)| *w).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        for wp in wps {
            let speeches: serde_json::Map<String, Value> = it
                .speeches
                .iter()
                .filter(|((w, _), _)| *w == wp)
                .map(|((_, p), n)| (p.clone(), json!(n)))
                .collect();
            let mut kinds: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
            for ((w, k, from, to), c) in &it.cells {
                if *w == wp {
                    kinds.entry(k).or_default().push(json!([from, to, c.whole, c.partial]));
                }
            }
            imap.insert(wp.to_string(), json!({"speeches": speeches, "cells": kinds}));
        }
        imap
    };
    write_json(
        &dir.join("interactions.json"),
        &json!({"fields": ["from", "to", "whole", "partial"], "wps": inter_map(&it), "blocs": inter_map(&ib),
                "unclassified_share": it.events_other as f64 / it.events_total.max(1) as f64}),
    )?;
    interactions::write_csv(&dir.join("interactions.csv"), &it)?;

    // topic_emotion.json — only once agenda topics have been labelled (`btvocab llm topics`).
    let model = crate::llm::default_model();
    let te_wps: Vec<u16> = o.wahlperioden.clone();
    let te = crate::llmjobs::topic_emotion(conn, &model, &te_wps, o.bootstrap_iters)?;
    let (tj, tc) = (dir.join("topic_emotion.json"), dir.join("topic_emotion.csv"));
    if te.titles_labelled > 0 && !te_wps.is_empty() {
        let mut j = crate::llmjobs::to_json(&te);
        let v = crate::llmjobs::emotion_validation(conn, &model)?;
        if v.n >= 500 {
            j["validation"] = crate::llmjobs::validation_json(&v);
        }
        write_json(&tj, &j)?;
        crate::llmjobs::write_csv(&tc, &te)?;
    } else {
        let _ = std::fs::remove_file(&tj);
        let _ = std::fs::remove_file(&tc);
    }

    // factcheck_alpha.json — newest checked claims per party (`btvocab claims alpha`).
    if let Some(src) = conn.path().map(Path::new).and_then(Path::parent).map(|d| d.join("factcheck_alpha.json")).filter(|p| p.exists()) {
        std::fs::copy(&src, dir.join("factcheck_alpha.json"))?;
    }
    // factcheck_pilot.json — fact-check preview page (#/faktencheck), from `btvocab claims pilot`.
    let pilot = conn.path().map(Path::new).and_then(Path::parent).map(|d| d.join("claims_pilot.json"));
    let fj = dir.join("factcheck_pilot.json");
    match pilot.filter(|p| p.exists()) {
        Some(p) => {
            std::fs::copy(&p, &fj)?;
        }
        None => {
            let _ = std::fs::remove_file(&fj);
        }
    }
    Ok(())
}

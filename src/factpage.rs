//! Data of the public fact-check page (`factcheck.json`, page #/faktencheck). Everything comes
//! from the night pipeline's tables — no pilot or example data:
//! - `progress`: eligible speeches, extractions, faithfulness checks, sample, checks, reviews;
//! - `density` / `blocs` / `types`: claims per 1,000 words of every extracted speech (current
//!   extraction version), per Wahlperiode × party and × government/opposition, with 95 % CIs;
//! - `verdicts`: AI verdict distribution of the checked sample claims per WP × bloc;
//! - `parties`: the checked claims themselves (`claims::alpha_json`), newest first;
//! - `costs`: measured from the night runs (job costs, durations, reuse) and the remaining queue.

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{claimaudit, claims, nightly};

/// Claims per party kept in full in the page data (newest first; human-reviewed ones always).
const MAX_PER_PARTY: usize = 150;
/// Strata with fewer speeches are drawn hollow (estimate unreliable).
const SMALL_N: usize = 30;

/// Ratio estimate Σc/Σw × 1000 with a 95 % CI (linearisation over speeches).
fn ratio_ci(rows: &[(i64, i64)]) -> (f64, f64, f64) {
    let n = rows.len() as f64;
    let (c, w) = rows.iter().fold((0.0, 0.0), |(c, w), (ci, wi)| (c + *ci as f64, w + *wi as f64));
    if w <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let r = c / w;
    if n < 2.0 {
        return (r * 1000.0, r * 1000.0, r * 1000.0);
    }
    let wbar = w / n;
    let ss: f64 = rows.iter().map(|(ci, wi)| (*ci as f64 - r * *wi as f64).powi(2)).sum();
    let se = (ss / (n * (n - 1.0))).sqrt() / wbar;
    (r * 1000.0, ((r - 1.96 * se) * 1000.0).max(0.0), (r + 1.96 * se) * 1000.0)
}

struct Sp {
    wp: i64,
    party: String,
    date: String,
    words: i64,
    claims: i64,
    stat: i64,
}

/// Every extracted speech of the nightly population (current extraction version).
fn extracted_speeches(conn: &Connection, cfg: &nightly::Config) -> Result<(Vec<Sp>, BTreeMap<String, i64>)> {
    let p = cfg.pipeline();
    let elig: HashSet<String> = nightly::eligible(conn)?.into_iter().map(|e| e.id).collect();
    let mut st = conn.prepare(
        "SELECT s.id, s.wahlperiode, s.party, s.date, m.n_tokens, c.reply
         FROM claim_pilot c JOIN speech s ON s.id = c.speech_id JOIN metrics m ON m.speech_id = s.id
         WHERE c.model = ?1 AND c.reasoning = ?2 AND c.prompt_version = ?3",
    )?;
    let mut out = Vec::new();
    let mut types: BTreeMap<String, i64> = BTreeMap::new();
    let rows = st.query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?))
    })?;
    for row in rows {
        let (id, wp, party, date, words, reply) = row?;
        if !elig.contains(&id) {
            continue;
        }
        let v: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        let cl = v["claims"].as_array().cloned().unwrap_or_default();
        let mut stat = 0;
        for c in &cl {
            let t = c["t"].as_str().unwrap_or("").to_string();
            stat += i64::from(t == "statistik");
            *types.entry(t).or_default() += 1;
        }
        out.push(Sp { wp, party, date, words, claims: cl.len() as i64, stat });
    }
    Ok((out, types))
}

fn density(sp: &[Sp], elig: &HashMap<(i64, String), i64>) -> (Vec<Value>, Vec<Value>) {
    let mut by: BTreeMap<(i64, String), Vec<&Sp>> = BTreeMap::new();
    let mut blocs: BTreeMap<(i64, &'static str), Vec<&Sp>> = BTreeMap::new();
    for s in sp {
        by.entry((s.wp, s.party.clone())).or_default().push(s);
        if let Some(b) = crate::interactions::bloc_on(&s.party, &s.date) {
            blocs.entry((s.wp, b)).or_default().push(s);
        }
    }
    let row = |v: &[&Sp]| {
        let cw: Vec<(i64, i64)> = v.iter().map(|s| (s.claims, s.words)).collect();
        let (est, lo, hi) = ratio_ci(&cw);
        let (from, to) = (v.iter().map(|s| s.date.as_str()).min().unwrap_or(""), v.iter().map(|s| s.date.as_str()).max().unwrap_or(""));
        json!({
            "speeches": v.len(), "words": v.iter().map(|s| s.words).sum::<i64>(), "claims": v.iter().map(|s| s.claims).sum::<i64>(),
            "stat": v.iter().map(|s| s.stat).sum::<i64>(), "est": est, "lo": lo, "hi": hi, "small": v.len() < SMALL_N,
            "from": from, "to": to,
        })
    };
    let parties = by
        .iter()
        .map(|((wp, party), v)| {
            let mut r = row(v);
            r["wp"] = json!(wp);
            r["party"] = json!(party);
            r["eligible"] = json!(elig.get(&(*wp, party.clone())).copied().unwrap_or(0));
            r
        })
        .collect();
    let blocs = blocs
        .iter()
        .map(|((wp, b), v)| {
            let mut r = row(v);
            r["wp"] = json!(wp);
            r["bloc"] = json!(b);
            r["parties"] = json!(v.iter().map(|s| s.party.as_str()).collect::<std::collections::BTreeSet<_>>());
            r
        })
        .collect();
    (parties, blocs)
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

/// Measured costs of the night runs (cost = API list-price equivalent of the subscription calls).
fn costs(conn: &Connection, cfg: &nightly::Config) -> Result<Value> {
    let mut stages = Vec::new();
    for (stage, version) in [("extract", cfg.v_extract()), ("faith", cfg.v_faith()), ("check", cfg.v_check())] {
        let rows: Vec<(f64, f64, bool)> = conn
            .prepare(
                "SELECT COALESCE(cost_equiv, 0), COALESCE(seconds, 0), COALESCE(model_ids, '') LIKE 'reuse:%'
                 FROM job WHERE stage = ?1 AND version = ?2 AND status = 'done'",
            )?
            .query_map(params![stage, version], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let paid: Vec<&(f64, f64, bool)> = rows.iter().filter(|r| !r.2).collect();
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM job WHERE stage = ?1 AND version = ?2 AND status IN ('pending', 'running')",
            params![stage, version],
            |r| r.get(0),
        )?;
        let med_cost = median(paid.iter().map(|r| r.0).collect());
        stages.push(json!({
            "stage": stage, "version": version, "done": rows.len(), "reused": rows.len() - paid.len(), "pending": pending,
            "cost": rows.iter().map(|r| r.0).sum::<f64>(),
            "median_cost": med_cost, "median_seconds": median(paid.iter().map(|r| r.1).collect()),
            "remaining_cost": med_cost.map(|m| m * pending as f64),
        }));
    }
    // Speeches per extraction job (batch) to turn job costs into per-speech costs.
    let (runs, total, hours, first): (i64, f64, f64, Option<String>) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(cost_equiv), 0),
                COALESCE(SUM(MAX(0, (julianday(ended_at) - julianday(started_at)) * 24 - COALESCE(paused_seconds, 0) / 3600.0)), 0),
                MIN(started_at)
         FROM night_run WHERE calls > 0 AND ended_at IS NOT NULL",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let last: Vec<Value> = conn
        .prepare(
            "SELECT started_at, ended_at, stop_reason, cost_equiv, done_extract, done_faith, done_check, COALESCE(manual, 0)
             FROM night_run WHERE calls > 0 AND ended_at IS NOT NULL ORDER BY id DESC LIMIT 7",
        )?
        .query_map([], |r| {
            Ok(json!({"started_at": r.get::<_, String>(0)?, "ended_at": r.get::<_, String>(1)?, "stop_reason": r.get::<_, Option<String>>(2)?,
                "cost": r.get::<_, f64>(3)?, "extract": r.get::<_, i64>(4)?, "faith": r.get::<_, i64>(5)?, "check": r.get::<_, i64>(6)?,
                "manual": r.get::<_, i64>(7)? != 0}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({
        "batch": cfg.batch, "runs": runs, "total_cost": total, "hours": hours, "since": first, "stages": stages, "last_runs": last,
        "weekly_cap": cfg.weekly_cap, "night_budget": cfg.budget,
    }))
}

/// Verdict distribution of the checked claims (current check version), split by WP × bloc, for
/// the sample (random within party × WP) and for the newest speeches.
fn verdicts(items: &[&Value]) -> Vec<Value> {
    let mut by: BTreeMap<(String, i64, String), Vec<&Value>> = BTreeMap::new();
    for c in items {
        let group = if c["sample"] == true { "sample" } else { "new" };
        let bloc = c["bloc"].as_str().unwrap_or("–").to_string();
        by.entry((group.into(), c["wp"].as_i64().unwrap_or(0), bloc)).or_default().push(c);
    }
    by.into_iter()
        .map(|((group, wp, bloc), v)| {
            let mut counts: BTreeMap<String, i64> = BTreeMap::new();
            for c in &v {
                *counts.entry(c["verdict"].as_str().unwrap_or("").to_string()).or_default() += 1;
            }
            let conf = v.iter().filter_map(|c| c["audited"].as_f64()).sum::<f64>() / v.len().max(1) as f64;
            json!({"group": group, "wp": wp, "bloc": bloc, "n": v.len(), "counts": counts, "mean_audited": conf,
                   "human": v.iter().filter(|c| c["human"] == true).count()})
        })
        .collect()
}

/// Build the page data. `gate`: minimum audited confidence for a claim to be shown by default.
pub fn build(conn: &Connection, cfg: &nightly::Config, gate: i64) -> Result<Value> {
    let p = cfg.pipeline();
    claims::set_prompt_version(p.prompt_version)?;
    let (ref_model, ref_variant) = (p.ref_model(), p.ref_variant());
    let check_name = format!("claude-cli/{}", p.check_model);

    // Checked claims of the current pipeline → their speeches.
    let keys: Vec<String> = conn
        .prepare("SELECT claim_key FROM claim_check WHERE model = ?1 AND version = ?2")?
        .query_map(params![check_name, p.check_version], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut ids: Vec<String> = keys.iter().filter_map(|k| k.split_once('#').map(|(s, _)| s.to_string())).collect();
    ids.sort();
    ids.dedup();
    let set = claims::speeches_by_id(conn, &ids)?;
    let keyset = claims::claim_keys(conn, &ref_model, &ref_variant, &set, false)?;
    // Fetches the cited sources of new checks (cached) and writes claim_audit.
    claimaudit::audit(conn, &check_name, &[p.check_version], Some(&keyset))?;
    let mut alpha = claims::alpha_json(conn, &p.check_model, &ref_model, &ref_variant, &set, p.check_version, gate)?;

    let sample: HashSet<String> =
        conn.prepare("SELECT claim_key FROM sample_claim")?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut all_items = Vec::new();
    for party in alpha["parties"].as_array_mut().into_iter().flatten() {
        let claims = party["claims"].as_array_mut().unwrap();
        for c in claims.iter_mut() {
            c["sample"] = json!(sample.contains(c["key"].as_str().unwrap_or("")));
        }
        all_items.extend(claims.iter().cloned());
        // Keep the newest MAX_PER_PARTY (already newest first), plus every human-reviewed one.
        let kept = claims.len();
        let mut i = 0;
        claims.retain(|c| {
            i += 1;
            i <= MAX_PER_PARTY || c["human"] == true
        });
        party["omitted"] = json!(kept - claims.len());
    }
    let verdict_rows = verdicts(&all_items.iter().collect::<Vec<_>>());

    // Density over all extracted speeches.
    let elig_list = nightly::eligible(conn)?;
    let mut elig: HashMap<(i64, String), i64> = HashMap::new();
    for e in &elig_list {
        *elig.entry((e.wp, e.party.clone())).or_default() += 1;
    }
    let (sp, types) = extracted_speeches(conn, cfg)?;
    let (dens, blocs) = density(&sp, &elig);
    let n_claims: i64 = sp.iter().map(|s| s.claims).sum();
    let n_words: i64 = sp.iter().map(|s| s.words).sum();
    let n_stat: i64 = sp.iter().map(|s| s.stat).sum();

    let count = |sql: &str| -> Result<i64> { Ok(conn.query_row(sql, [], |r| r.get(0))?) };
    let faith_claims: i64 = conn.query_row(
        "SELECT COUNT(*) FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4",
        params![ref_model, ref_variant, p.prompt_version, cfg.faith_model_name()],
        |r| r.get(0),
    )?;
    let faith_ok: i64 = conn.query_row(
        "SELECT COUNT(*) FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4 AND asserted = 1 AND faithful = 'ja'",
        params![ref_model, ref_variant, p.prompt_version, cfg.faith_model_name()],
        |r| r.get(0),
    )?;
    let strata = elig.len() as i64;
    let sample_checked = all_items.iter().filter(|c| c["sample"] == true).count();
    let progress = json!({
        "eligible": elig_list.len(), "extracted": sp.len(), "claims": n_claims, "words": n_words, "stat": n_stat,
        "faith_claims": faith_claims, "faith_ok": faith_ok,
        "strata": strata, "per_stratum": cfg.sample_per_stratum, "sample_target": strata * cfg.sample_per_stratum,
        "sample_checked": sample_checked, "checked": all_items.len(), "human": all_items.iter().filter(|c| c["human"] == true).count(),
        "reused": count("SELECT COUNT(*) FROM claim_check WHERE reused_from IS NOT NULL")?,
        "wps": nightly::BACKLOG_WPS,
    });

    // Iteration log: audit metrics per check prompt version on the pilot dev set (numeric claims of
    // the Gemini extraction run) — how the check prompt was developed.
    let pilot = claims::sample(conn)?;
    let dev = claims::claim_keys(conn, "google/gemini-2.5-flash", "none", &pilot, true)?;
    let its = claimaudit::audit(conn, &check_name, &[2, 3, 4, 5, 6, 7, 8, 9], Some(&dev))?;

    let a = alpha.as_object_mut().unwrap();
    a.insert("progress".into(), progress);
    a.insert("density".into(), json!(dens));
    a.insert("blocs".into(), json!(blocs));
    a.insert("types".into(), json!(types));
    a.insert("verdicts".into(), json!(verdict_rows));
    a.insert("costs".into(), costs(conn, cfg)?);
    a.insert("faith_model".into(), json!(cfg.faith_model_name()));
    a.insert("iterations".into(), Value::Array(its.iter().filter(|s| s.n > 0).map(claimaudit::to_json).collect()));
    Ok(alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_ci_brackets_the_estimate() {
        let rows = vec![(3, 1000), (5, 1000), (1, 500), (8, 2000)];
        let (est, lo, hi) = ratio_ci(&rows);
        assert!((est - 17.0 / 4.5).abs() < 1e-9);
        assert!(lo < est && est < hi);
        assert_eq!(ratio_ci(&[]), (0.0, 0.0, 0.0));
    }
}

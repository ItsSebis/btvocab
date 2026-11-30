//! M9: reuse check results for claims that repeat across speeches ("Die Inflation lag 2024 bei
//! 2,2 %" is said in many debates). A repeated claim gets a copy of an earlier, trustworthy check
//! (`claim_check.reused_from`) instead of a new `claude -p` call.
//!
//! Fingerprint = bucket (the numbers in the claim + its reference period) plus a set of content
//! word stems. Two claims match when the buckets are equal and the stems overlap enough (Jaccard ≥
//! 0.5 with numbers, ≥ 0.8 without — a claim without numbers has only its words to go by).
//! Reference period "aktuell" / empty means the speech's month, so "aktuell 2,2 %" said in 2024
//! and in 2026 are different claims.
//!
//! Donor (the check that is copied): same check model/version, not itself a copy, verdict other
//! than "nicht prüfbar", and either a human confirmation/correction or audited confidence ≥ gate
//! with evidence found by the audit. Under the date rule (check v9) the verdict is the truth for
//! the reference period, so it carries over; only "damals belegbar" depends on the speech date
//! and is re-derived.

use std::collections::{BTreeSet, HashMap};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::claims::Pipeline;

pub const FP_TABLE: &str = "CREATE TABLE IF NOT EXISTS claim_fp (
    claim_key TEXT NOT NULL, ref_model TEXT NOT NULL, ref_variant TEXT NOT NULL, prompt_version INTEGER NOT NULL,
    bucket TEXT NOT NULL, words TEXT NOT NULL, speech_date TEXT NOT NULL,
    PRIMARY KEY (claim_key, ref_model, ref_variant, prompt_version)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS claim_fp_bucket ON claim_fp(bucket, ref_model, ref_variant, prompt_version);";

pub fn ensure_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(FP_TABLE)?;
    Ok(())
}

const STOP: &[&str] = &[
    "eine", "einer", "eines", "einem", "einen", "nicht", "mehr", "nach", "seit", "über", "unter", "sind", "wird", "wurde",
    "wurden", "werden", "haben", "hatte", "hatten", "sich", "dass", "diese", "dieser", "dieses", "dies", "auch", "noch",
    "rund", "etwa", "fast", "insgesamt", "laut", "sowie", "beim", "jahr", "jahre", "jahren", "jahres", "lag", "lagen",
    "betrug", "beträgt", "liegt", "gibt", "gab", "derzeit", "aktuell", "heute", "damit", "dabei", "durch", "gegen",
    "ihre", "seine", "ihrer", "seiner", "deren", "dessen", "welche", "zwischen", "bereits", "mindestens", "knapp",
    // units and the country: present in most numeric claims, they say nothing about the subject
    // ("prozentpunkte" stays: % and percentage points differ)
    "prozent", "euro", "millionen", "milliarden", "deutschland", "deutschen", "deutsche", "deutscher", "bundesrepublik",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Fp {
    pub bucket: String,
    pub words: BTreeSet<String>,
}

/// Numbers as written in German ("1.200" = 1200, "2,2" = 2.2), normalised: thousands dots
/// dropped, decimal comma kept, trailing ",0" dropped. Sorted, deduplicated.
fn numbers(s: &str) -> Vec<String> {
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut BTreeSet<String>| {
        let t = cur.trim_end_matches(['.', ',']).replace('.', "");
        let t = t.strip_suffix(",0").unwrap_or(&t).to_string();
        if !t.is_empty() {
            out.insert(t);
        }
        cur.clear();
    };
    for ch in s.chars() {
        if ch.is_ascii_digit() || ((ch == '.' || ch == ',') && !cur.is_empty()) {
            cur.push(ch);
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out.into_iter().collect()
}

fn period(ref_period: &str, speech_date: &str) -> String {
    let p = ref_period.trim().to_lowercase();
    if p.is_empty() || ["aktuell", "derzeit", "heute", "zurzeit", "gegenwärtig"].contains(&p.as_str()) {
        speech_date.get(..7).unwrap_or(speech_date).to_string()
    } else {
        p.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// Fingerprint of an extracted claim (`c`, `ref_period`) said on `speech_date` (YYYY-MM-DD).
pub fn fingerprint(claim: &Value, speech_date: &str) -> Fp {
    let text = claim["c"].as_str().unwrap_or("");
    let nums = numbers(text);
    let words = text
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 4 && !w.chars().any(|c| c.is_ascii_digit()) && !STOP.contains(&w.as_str()))
        .map(|w| w.chars().take(6).collect::<String>())
        .collect();
    Fp { bucket: format!("{}|{}", nums.join(" "), period(claim["ref_period"].as_str().unwrap_or(""), speech_date)), words }
}

fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f64 / union as f64
}

/// Do two fingerprints denote the same claim?
pub fn same(a: &Fp, b: &Fp) -> bool {
    if a.bucket != b.bucket {
        return false;
    }
    let with_numbers = !a.bucket.starts_with('|');
    !a.words.is_empty() && jaccard(&a.words, &b.words) >= if with_numbers { 0.5 } else { 0.8 }
}

fn store_fp(conn: &Connection, p: &Pipeline, key: &str, fp: &Fp, date: &str) -> Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO claim_fp VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![key, p.ref_model(), p.ref_variant(), p.prompt_version, fp.bucket, serde_json::to_string(&fp.words)?, date],
    )?;
    Ok(())
}

/// Fingerprints for every claim of the pipeline's extraction run that has a check (so it can be
/// a donor). Idempotent; cheap (no LLM). Returns the number of fingerprints written.
pub fn backfill(conn: &Connection, p: &Pipeline) -> Result<usize> {
    ensure_tables(conn)?;
    let mut st = conn.prepare(
        "SELECT cp.speech_id, s.date, cp.reply FROM claim_pilot cp JOIN speech s ON s.id = cp.speech_id
         WHERE cp.model = ?1 AND cp.reasoning = ?2 AND cp.prompt_version = ?3
           AND EXISTS (SELECT 1 FROM claim_check k WHERE k.claim_key LIKE cp.speech_id || '#%' AND k.model = ?4 AND k.version = ?5)",
    )?;
    let rows: Vec<(String, String, String)> = st
        .query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version, format!("claude-cli/{}", p.check_model), p.check_version], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut n = 0;
    for (sid, date, reply) in rows {
        let v: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        for (i, c) in v["claims"].as_array().into_iter().flatten().enumerate() {
            store_fp(conn, p, &format!("{sid}#{i}"), &fingerprint(c, &date), &date)?;
            n += 1;
        }
    }
    Ok(n)
}

/// "damals belegbar" for a copy said on `new_date`, from the donor's value (said on `donor_date`).
fn known_for(donor_known: &str, donor_date: &str, new_date: &str) -> &'static str {
    match donor_known {
        "ja" if new_date >= donor_date => "ja",
        "nein" if new_date <= donor_date => "nein",
        _ => "unklar",
    }
}

/// If an earlier trustworthy check of the same claim exists, store a copy for `key` (cost 0) and
/// return the donor's key. Always records the fingerprint of `key`, so it can be a donor later.
pub fn try_reuse(conn: &Connection, p: &Pipeline, gate: i64, key: &str, claim: &Value, speech_date: &str) -> Result<Option<String>> {
    ensure_tables(conn)?;
    let fp = fingerprint(claim, speech_date);
    store_fp(conn, p, key, &fp, speech_date)?;
    let mname = format!("claude-cli/{}", p.check_model);
    let mut st = conn.prepare(
        "SELECT f.claim_key, f.words, f.speech_date, COALESCE(a.audited_conf, -1), COALESCE(a.evidence_ok, 0), COALESCE(r.action, '')
         FROM claim_fp f
         JOIN claim_check k ON k.claim_key = f.claim_key AND k.model = ?5 AND k.version = ?6 AND k.reused_from IS NULL
         LEFT JOIN claim_audit a ON a.claim_key = k.claim_key AND a.model = k.model AND a.version = k.version
         LEFT JOIN claim_review r ON r.claim_key = k.claim_key AND r.check_model = k.model AND r.check_version = k.version
         WHERE f.bucket = ?1 AND f.ref_model = ?2 AND f.ref_variant = ?3 AND f.prompt_version = ?4 AND f.claim_key <> ?7
           AND k.verdict <> 'nicht prüfbar'",
    )?;
    let sid = key.split('#').next().unwrap_or("");
    let mut best: Option<(i64, String, String)> = None; // (score, key, date)
    let rows = st.query_map(params![fp.bucket, p.ref_model(), p.ref_variant(), p.prompt_version, mname, p.check_version, key], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?, r.get::<_, bool>(4)?, r.get::<_, String>(5)?))
    })?;
    for row in rows {
        let (dkey, words, ddate, audited, evidence, action) = row?;
        if dkey.split('#').next() == Some(sid) {
            continue; // the same speech repeating itself is not a second source of truth
        }
        let human = matches!(action.as_str(), "confirm" | "correct");
        if matches!(action.as_str(), "bad_extraction" | "not_checkable") || !(human || (evidence && audited >= gate)) {
            continue;
        }
        let dfp = Fp { bucket: fp.bucket.clone(), words: serde_json::from_str(&words).unwrap_or_default() };
        if !same(&fp, &dfp) {
            continue;
        }
        let score = if human { 1000 } else { audited };
        if best.as_ref().is_none_or(|b| score > b.0) {
            best = Some((score, dkey, ddate));
        }
    }
    let Some((_, donor, donor_date)) = best else { return Ok(None) };
    let raw: String = conn.query_row(
        "SELECT COALESCE(raw, '{}') FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
        params![donor, mname, p.check_version],
        |r| r.get(0),
    )?;
    let mut raw: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
    let known = known_for(raw["known_at_speech"].as_str().unwrap_or("unklar"), &donor_date, speech_date);
    if raw.is_object() {
        raw["known_at_speech"] = json!(known);
        raw["id"] = json!(key);
        raw["reused_from"] = json!(donor);
    }
    conn.execute(
        "INSERT OR REPLACE INTO claim_check (claim_key, model, version, verdict, value, sources, note, confidence, confidence_reason,
             input_tokens, output_tokens, cost_equiv, seconds, turns, created_at, raw, reused_from)
         SELECT ?1, model, version, verdict, value, sources, note, confidence, confidence_reason, 0, 0, 0.0, 0.0, 0, ?4, ?5, claim_key
         FROM claim_check WHERE claim_key = ?2 AND model = ?3 AND version = ?6",
        params![key, donor, mname, crate::fetch::now_iso(), raw.to_string(), p.check_version],
    )?;
    // The audit of the donor holds for the copy until the daily audit recomputes it.
    let _ = conn.execute(
        "INSERT OR REPLACE INTO claim_audit (claim_key, model, version, sources, reachable, pdf, post_date, value_found, quotes,
             quotes_found, evidence_ok, model_conf, rubric_conf, audited_conf)
         SELECT ?1, model, version, sources, reachable, pdf, post_date, value_found, quotes, quotes_found, evidence_ok, model_conf,
             rubric_conf, audited_conf FROM claim_audit WHERE claim_key = ?2 AND model = ?3 AND version = ?4",
        params![key, donor, mname, p.check_version],
    );
    Ok(Some(donor))
}

/// The donor of a reused check (None for an own check).
pub fn donor_of(conn: &Connection, key: &str, model: &str, version: i64) -> Option<String> {
    conn.query_row(
        "SELECT reused_from FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
        params![key, model, version],
        |r| r.get::<_, Option<String>>(0),
    )
    .optional()
    .ok()
    .flatten()
    .flatten()
}

/// `claims dupes`: how often do claims of the extraction run repeat a claim of an EARLIER speech
/// (by date)? That share is the upper bound of what check reuse saves. Prints examples.
pub fn measure(conn: &Connection, p: &Pipeline, examples: usize) -> Result<Value> {
    let mut st = conn.prepare(
        "SELECT cp.speech_id, s.date, cp.reply FROM claim_pilot cp JOIN speech s ON s.id = cp.speech_id
         WHERE cp.model = ?1 AND cp.reasoning = ?2 AND cp.prompt_version = ?3 ORDER BY s.date, cp.speech_id",
    )?;
    let rows: Vec<(String, String, String)> =
        st.query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut seen: HashMap<String, Vec<(String, Fp, String)>> = HashMap::new(); // bucket → (speech, fp, text)
    let (mut n, mut n_num, mut dup, mut dup_num) = (0usize, 0usize, 0usize, 0usize);
    let mut ex = Vec::new();
    for (sid, date, reply) in &rows {
        let v: Value = serde_json::from_str(reply).unwrap_or(Value::Null);
        for c in v["claims"].as_array().into_iter().flatten() {
            let fp = fingerprint(c, date);
            let text = c["c"].as_str().unwrap_or("").to_string();
            let has_num = !fp.bucket.starts_with('|');
            n += 1;
            n_num += usize::from(has_num);
            let hit = seen.get(&fp.bucket).and_then(|v| v.iter().find(|(s, f, _)| s != sid && same(&fp, f)));
            if let Some((_, _, earlier)) = hit {
                dup += 1;
                dup_num += usize::from(has_num);
                if ex.len() < examples {
                    ex.push(json!({"earlier": earlier, "later": text, "bucket": fp.bucket}));
                }
            }
            seen.entry(fp.bucket.clone()).or_default().push((sid.clone(), fp, text));
        }
    }
    let share = |a: usize, b: usize| if b == 0 { 0.0 } else { a as f64 / b as f64 };
    Ok(json!({
        "speeches": rows.len(), "claims": n, "repeats": dup, "repeat_share": share(dup, n),
        "numeric_claims": n_num, "numeric_repeats": dup_num, "numeric_repeat_share": share(dup_num, n_num), "examples": ex,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(c: &str, p: &str, d: &str) -> Fp {
        fingerprint(&json!({"c": c, "ref_period": p}), d)
    }

    #[test]
    fn numbers_are_normalised() {
        assert_eq!(numbers("1.200 Euro, 2,2 % und 3,0 Mio. am 3. Oktober"), vec!["1200", "2,2", "3"]);
        assert_eq!(numbers("keine"), Vec::<String>::new());
    }

    #[test]
    fn paraphrases_match_other_figures_do_not() {
        let a = fp("Die Inflationsrate in Deutschland lag 2024 bei 2,2 Prozent.", "2024", "2025-03-01");
        let b = fp("Die Inflationsrate in Deutschland betrug 2024 durchschnittlich 2,2 Prozent.", "2024", "2025-06-01");
        let c = fp("Die Inflationsrate in Deutschland lag 2024 bei 2,5 Prozent.", "2024", "2025-03-01");
        let d = fp("Das Wirtschaftswachstum in Deutschland lag 2024 bei 2,2 Prozent.", "2024", "2025-03-01");
        assert!(same(&a, &b));
        assert!(!same(&a, &c)); // other number → other bucket
        assert!(!same(&a, &d), "{:?} {:?}", a.words, d.words); // same numbers, other subject
    }

    #[test]
    fn aktuell_means_the_speech_month() {
        let a = fp("Die Arbeitslosenquote liegt bei 6,3 Prozent.", "aktuell", "2025-03-01");
        let b = fp("Die Arbeitslosenquote liegt bei 6,3 Prozent.", "", "2025-03-20");
        let c = fp("Die Arbeitslosenquote liegt bei 6,3 Prozent.", "aktuell", "2026-03-01");
        assert!(same(&a, &b));
        assert!(!same(&a, &c));
    }

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA).unwrap();
        crate::nightrun::ensure_tables(&c).unwrap();
        crate::claimaudit::ensure_tables(&c).unwrap();
        c
    }

    fn pipe() -> Pipeline {
        Pipeline { extract_model: "haiku".into(), batch: 5, prompt_version: 3, faith_model: "haiku".into(), check_model: "haiku".into(), check_version: 9, reuse_gate: Some(60) }
    }

    fn speech(c: &Connection, id: &str, date: &str, claim: &str) -> Value {
        c.execute(
            "INSERT INTO speech(id, rede_id, source, wahlperiode, session, date, speaker_name, party, top_title, text)
             VALUES (?1, ?1, 'bt-xml', 21, 7, ?2, 'A', 'SPD', 'T', 'x')",
            params![id, date],
        )
        .unwrap();
        let cl = json!({"q": "q", "c": claim, "t": "statistik", "num": true, "src": "", "ref_period": "2024"});
        c.execute(
            "INSERT INTO claim_pilot VALUES (?1, 'claude-cli/haiku', 3, 'batch5', 100, 1, 1, 0, NULL, 1.0, ?2, '2025-01-01T00:00:00Z')",
            params![id, json!({"claims": [cl]}).to_string()],
        )
        .unwrap();
        cl
    }

    fn check(c: &Connection, key: &str, verdict: &str, audited: i64, evidence: bool, known: &str) {
        c.execute(
            "INSERT INTO claim_check(claim_key, model, version, verdict, value, sources, note, confidence, confidence_reason, cost_equiv, created_at, raw)
             VALUES (?1, 'claude-cli/haiku', 9, ?2, '2,2 %', '[]', 'n', 80, 'r', 0.06, 't', ?3)",
            params![key, verdict, json!({"id": key, "verdict": verdict, "known_at_speech": known}).to_string()],
        )
        .unwrap();
        c.execute("INSERT INTO claim_audit VALUES (?1, 'claude-cli/haiku', 9, 1, 1, 0, 0, 1, 1, 1, ?2, 80, 70, ?3)", params![key, evidence, audited]).unwrap();
    }

    const INFL: &str = "Die Inflationsrate in Deutschland lag 2024 bei 2,2 Prozent.";

    #[test]
    fn reuse_copies_a_trusted_check_and_inherits_reviews() {
        let c = db();
        let p = pipe();
        speech(&c, "a", "2025-02-01", INFL);
        check(&c, "a#0", "bestätigt", 75, true, "ja");
        backfill(&c, &p).unwrap();
        let cl = speech(&c, "b", "2025-05-01", "Die Inflationsrate lag 2024 in Deutschland bei 2,2 Prozent.");
        assert_eq!(try_reuse(&c, &p, 60, "b#0", &cl, "2025-05-01").unwrap().as_deref(), Some("a#0"));
        let (v, cost, from, raw): (String, f64, String, String) = c
            .query_row("SELECT verdict, cost_equiv, reused_from, raw FROM claim_check WHERE claim_key = 'b#0'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        assert_eq!((v.as_str(), cost, from.as_str()), ("bestätigt", 0.0, "a#0"));
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap()["known_at_speech"], "ja");
        let audited: i64 = c.query_row("SELECT audited_conf FROM claim_audit WHERE claim_key = 'b#0'", [], |r| r.get(0)).unwrap();
        assert_eq!(audited, 75);
        // an earlier speech gets "unklar" (the donor's sources may postdate it); a copy is never a donor
        let cl = speech(&c, "z", "2024-12-01", INFL);
        assert_eq!(try_reuse(&c, &p, 60, "z#0", &cl, "2024-12-01").unwrap().as_deref(), Some("a#0"));
        let raw: String = c.query_row("SELECT raw FROM claim_check WHERE claim_key = 'z#0'", [], |r| r.get(0)).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&raw).unwrap()["known_at_speech"], "unklar");
        // a human confirmation of the donor reaches the copy; "bad extraction" does not
        c.execute("INSERT INTO claim_review(claim_key, check_model, check_version, action, reviewed_at) VALUES ('a#0', 'claude-cli/haiku', 9, 'confirm', 't')", []).unwrap();
        assert_eq!(crate::review::for_alpha(&c, "b#0", "claude-cli/haiku", 9).unwrap()["action"], "confirm");
        c.execute("UPDATE claim_review SET action = 'bad_extraction'", []).unwrap();
        assert!(crate::review::for_alpha(&c, "b#0", "claude-cli/haiku", 9).is_none());
    }

    #[test]
    fn no_reuse_below_gate_without_evidence_or_for_other_claims() {
        let c = db();
        let p = pipe();
        speech(&c, "a", "2025-02-01", INFL);
        check(&c, "a#0", "bestätigt", 50, true, "ja");
        speech(&c, "e", "2025-02-02", "Die Arbeitslosenquote lag 2024 bei 2,2 Prozent.");
        check(&c, "e#0", "bestätigt", 90, true, "ja");
        backfill(&c, &p).unwrap();
        let cl = speech(&c, "b", "2025-05-01", INFL);
        assert_eq!(try_reuse(&c, &p, 60, "b#0", &cl, "2025-05-01").unwrap(), None); // a: below gate; e: other subject
        c.execute("UPDATE claim_audit SET audited_conf = 90, evidence_ok = 0 WHERE claim_key = 'a#0'", []).unwrap();
        assert_eq!(try_reuse(&c, &p, 60, "b#0", &cl, "2025-05-01").unwrap(), None); // no evidence
        c.execute("UPDATE claim_audit SET evidence_ok = 1 WHERE claim_key = 'a#0'", []).unwrap();
        c.execute("UPDATE claim_check SET verdict = 'nicht prüfbar' WHERE claim_key = 'a#0'", []).unwrap();
        assert_eq!(try_reuse(&c, &p, 60, "b#0", &cl, "2025-05-01").unwrap(), None); // nothing to copy
    }

    #[test]
    fn known_at_speech_is_rederived() {
        assert_eq!(known_for("ja", "2025-01-01", "2025-06-01"), "ja");
        assert_eq!(known_for("ja", "2025-06-01", "2025-01-01"), "unklar");
        assert_eq!(known_for("nein", "2025-06-01", "2025-01-01"), "nein");
        assert_eq!(known_for("nein", "2025-01-01", "2025-06-01"), "unklar");
    }
}

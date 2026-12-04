//! Human review of AI fact-check suggestions (docs/nightly-factcheck-spec.md §6.3, §6.4).
//!
//! `claim_review` holds one row per (claim, check model, check version). The admin page lists
//! cards (`list`), saves a review (`save`) and shows AI-vs-human agreement (`agreement`);
//! `claims::alpha_json` merges the rows into the public fact-check data (`for_alpha`).

use std::collections::HashMap;

use anyhow::{Result, bail};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde_json::{Value, json};

use crate::nightly::Config;

pub const REVIEW_TABLE: &str = "CREATE TABLE IF NOT EXISTS claim_review (
  claim_key TEXT NOT NULL, check_model TEXT NOT NULL, check_version INTEGER NOT NULL,
  ai_verdict TEXT, ai_audited INTEGER,                 -- snapshot of what was reviewed
  action TEXT NOT NULL,                                -- confirm | correct | bad_extraction | not_checkable | skip
  verdict TEXT, note TEXT, source_url TEXT,
  reviewed_at TEXT NOT NULL,
  PRIMARY KEY (claim_key, check_model, check_version));";

pub fn ensure_table(conn: &Connection) -> Result<()> {
    Ok(conn.execute_batch(REVIEW_TABLE)?)
}

pub const ACTIONS: [&str; 5] = ["confirm", "correct", "bad_extraction", "not_checkable", "skip"];
pub const VERDICTS: [&str; 4] = ["bestätigt", "ungenau", "widerlegt", "nicht prüfbar"];
/// Minimum audited confidence for a claim to appear on the public page (same default as `claims alpha`).
pub const GATE: i64 = 60;

// --- small helpers -----------------------------------------------------------------------------

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && s.is_char_boundary(i + 1) && s.is_char_boundary(i + 3) {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `?a=b&c=d` of a request URL → map (decoded).
pub fn query_map(url: &str) -> HashMap<String, String> {
    let q = url.split('#').next().unwrap_or("").split_once('?').map(|x| x.1).unwrap_or("");
    q.split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| kv.split_once('=').unwrap_or((kv, "")))
        .map(|(k, v)| (percent_decode(k), percent_decode(v)))
        .collect()
}

/// Alphanumeric runs of `text` as (start, end, lowercase token) — the same tokens `claims::norm` joins.
fn tokens(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(usize, String)> = None;
    for (i, c) in text.char_indices() {
        if c.is_alphanumeric() {
            cur.get_or_insert((i, String::new())).1.extend(c.to_lowercase());
        } else if let Some((s, t)) = cur.take() {
            out.push((s, i, t));
        }
    }
    if let Some((s, t)) = cur {
        out.push((s, text.len(), t));
    }
    out
}

/// Context of a quote: `(before, quote as written in the speech, after)` with two sentences on
/// each side of the sentences the quote touches. `None` if the quote is not in the text
/// (normalised match: case, punctuation and whitespace ignored).
pub fn context(text: &str, quote: &str) -> Option<(String, String, String)> {
    let q: Vec<String> = tokens(quote).into_iter().map(|t| t.2).collect();
    if q.is_empty() {
        return None;
    }
    let toks = tokens(text);
    let at = toks.windows(q.len()).position(|w| w.iter().zip(&q).all(|(a, b)| &a.2 == b))?;
    let (ms, me) = (toks[at].0, toks[at + q.len() - 1].1);
    let sents = crate::text::sentences(text);
    if sents.is_empty() {
        return None;
    }
    let base = text.as_ptr() as usize;
    let span = |s: &str| (s.as_ptr() as usize - base, s.as_ptr() as usize - base + s.len());
    let first = sents.iter().position(|s| span(s).1 > ms).unwrap_or(0);
    let last = sents.iter().rposition(|s| span(s).0 < me).unwrap_or(sents.len() - 1);
    let from = first.saturating_sub(2);
    let to = (last + 2).min(sents.len() - 1);
    let (cs, ce) = (span(sents[from]).0.min(ms), span(sents[to]).1.max(me));
    Some((text[cs..ms].to_string(), text[ms..me].to_string(), text[me..ce].to_string()))
}

pub fn protocol_url(wp: i64, session: i64) -> String {
    format!("https://dserver.bundestag.de/btp/{wp:02}/{wp:02}{session:03}.pdf")
}

// --- list ----------------------------------------------------------------------------------------

struct Where {
    sql: String,
    params: Vec<Sql>,
}

const SHOWN_GATE: &str = "(k.verdict <> 'nicht prüfbar' AND COALESCE(a.evidence_ok, 0) = 1 AND COALESCE(a.audited_conf, 0) >= ? AND f.asserted = 1 AND f.faithful = 'ja')";

fn build(cfg: &Config, q: &HashMap<String, String>) -> Result<Where> {
    let p = cfg.pipeline();
    let mut sql = String::from(
        "FROM claim_check k
         JOIN speech s ON s.id = substr(k.claim_key, 1, instr(k.claim_key, '#') - 1)
         LEFT JOIN claim_audit a ON a.claim_key = k.claim_key AND a.model = k.model AND a.version = k.version
         LEFT JOIN claim_faith f ON f.claim_key = k.claim_key AND f.ref_model = ? AND f.ref_variant = ? AND f.prompt_version = ? AND f.model = ?
         LEFT JOIN claim_review r ON r.claim_key = k.claim_key AND r.check_model = k.model AND r.check_version = k.version
         WHERE k.model = ? AND k.version = ?
           AND EXISTS (SELECT 1 FROM claim_pilot cp WHERE cp.speech_id = s.id AND cp.model = ? AND cp.reasoning = ? AND cp.prompt_version = ?)",
    );
    let mut ps: Vec<Sql> = vec![
        p.ref_model().into(), p.ref_variant().into(), cfg.prompt_version.into(), cfg.faith_model_name().into(),
        cfg.check_model_name().into(), cfg.check_version.into(),
        p.ref_model().into(), p.ref_variant().into(), cfg.prompt_version.into(),
    ];
    let get = |k: &str| q.get(k).map(|s| s.trim()).filter(|s| !s.is_empty() && *s != "all");
    if let Some(v) = get("party") {
        sql += " AND s.party = ?";
        ps.push(v.to_string().into());
    }
    if let Some(v) = get("wp") {
        let Ok(n) = v.parse::<i64>() else { bail!("wp: number expected") };
        sql += " AND s.wahlperiode = ?";
        ps.push(n.into());
    }
    if let Some(v) = get("bloc") {
        if v != crate::interactions::GOV && v != crate::interactions::OPP {
            bail!("bloc: Regierung or Opposition");
        }
        sql += &format!(" AND {} = ?", crate::interactions::bloc_sql());
        ps.push(v.to_string().into());
    }
    if let Some(v) = get("verdict") {
        if !VERDICTS.contains(&v) {
            bail!("verdict: one of {}", VERDICTS.join(", "));
        }
        sql += " AND k.verdict = ?";
        ps.push(v.to_string().into());
    }
    match get("faith") {
        None => {}
        Some("passed") => sql += " AND f.asserted = 1 AND f.faithful = 'ja'",
        Some("failed") => sql += " AND f.claim_key IS NOT NULL AND NOT (f.asserted = 1 AND f.faithful = 'ja')",
        Some(_) => bail!("faith: passed or failed"),
    }
    let sample = "EXISTS (SELECT 1 FROM sample_claim sc WHERE sc.claim_key = k.claim_key)";
    let manual = "EXISTS (SELECT 1 FROM check_target ct WHERE ct.speech_id = s.id AND ct.source = 'manual')";
    match get("source") {
        None => {}
        Some("sample") => sql += &format!(" AND {sample}"),
        Some("manual") => sql += &format!(" AND NOT {sample} AND {manual}"),
        Some("new") => sql += &format!(" AND NOT {sample} AND NOT {manual}"),
        Some(_) => bail!("source: new, sample or manual"),
    }
    // Would appear on the public page: passes the gate, or a human confirmed/corrected it; never bad extractions.
    let shown = format!("((r.action IS NULL OR r.action <> 'bad_extraction') AND ({SHOWN_GATE} OR COALESCE(r.action IN ('confirm', 'correct'), 0)))");
    match get("shown") {
        None => {}
        Some(v @ ("yes" | "no")) => {
            sql += &format!(" AND {}{shown}", if v == "no" { "NOT " } else { "" });
            ps.push(GATE.into());
        }
        Some(_) => bail!("shown: yes or no"),
    }
    match q.get("reviewed").map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or("no") {
        "no" => sql += " AND r.claim_key IS NULL",
        "yes" => sql += " AND r.action <> 'skip'",
        "skipped" => sql += " AND r.action = 'skip'",
        "all" => {}
        _ => bail!("reviewed: no, yes, skipped or all"),
    }
    Ok(Where { sql, params: ps })
}

fn order_by(q: &HashMap<String, String>) -> Result<String> {
    let sort = q.get("sort").map(String::as_str).filter(|s| !s.is_empty()).unwrap_or("audited");
    let dir = |default_desc: bool| match q.get("order").map(String::as_str) {
        Some("asc") => "ASC",
        Some("desc") => "DESC",
        _ if default_desc => "DESC",
        _ => "ASC",
    };
    // Human-reviewed claims (not skipped) always come first, whatever the sort.
    let human_first = "CASE WHEN r.action IN ('confirm', 'correct', 'not_checkable') THEN 0 ELSE 1 END, ";
    let rest = match sort {
        "audited" => format!("COALESCE(a.audited_conf, -1) {}, s.date DESC, k.claim_key", dir(false)),
        "model" => format!("COALESCE(k.confidence, -1) {}, s.date DESC, k.claim_key", dir(false)),
        "date" => format!("s.date {}, k.claim_key", dir(true)),
        // 'widerlegt' first, then the most confident (a confident wrong 'widerlegt' is the costliest error).
        "risk" => format!("CASE WHEN k.verdict = 'widerlegt' THEN 0 ELSE 1 END, COALESCE(a.audited_conf, -1) {}, s.date DESC, k.claim_key", dir(true)),
        _ => bail!("sort: audited, model, date or risk"),
    };
    Ok(format!("{human_first}{rest}"))
}

/// Cards of the review queue: `{total, offset, limit, cards: [...]}`.
pub fn list(conn: &Connection, cfg: &Config, q: &HashMap<String, String>) -> Result<Value> {
    ensure_table(conn)?;
    crate::claimaudit::ensure_tables(conn)?;
    let w = build(cfg, q)?;
    let order = order_by(q)?;
    let limit = q.get("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(50).clamp(1, 200);
    let offset = q.get("offset").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).max(0);
    let total: i64 = conn.query_row(&format!("SELECT COUNT(*) {}", w.sql), params_from_iter(w.params.iter()), |r| r.get(0))?;
    let mut ps = w.params.clone();
    ps.push(limit.into());
    ps.push(offset.into());
    let keys: Vec<String> = conn
        .prepare(&format!("SELECT k.claim_key {} ORDER BY {order} LIMIT ? OFFSET ?", w.sql))?
        .query_map(params_from_iter(ps.iter()), |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let cards = keys.iter().filter_map(|k| card(conn, cfg, k).transpose()).collect::<Result<Vec<_>>>()?;
    Ok(json!({"total": total, "offset": offset, "limit": limit, "cards": cards}))
}

/// One review card (None if the claim has no check result for the current pipeline).
pub fn card(conn: &Connection, cfg: &Config, key: &str) -> Result<Option<Value>> {
    let p = cfg.pipeline();
    let (cm, cv) = (cfg.check_model_name(), cfg.check_version);
    type Chk = (String, Option<String>, String, Option<String>, Option<i64>, Option<String>, String);
    let chk: Option<Chk> = conn
        .query_row(
            "SELECT verdict, value, sources, note, confidence, confidence_reason, COALESCE(raw, '') FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
            params![key, cm, cv],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional()?;
    let Some((verdict, value, sources, note, conf, reason, raw)) = chk else { return Ok(None) };
    let raw: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let (sid, idx) = key.split_once('#').unwrap_or((key, "0"));
    type Sp = (String, String, String, i64, i64, String, String);
    let sp: Option<Sp> = conn
        .query_row(
            "SELECT COALESCE(speaker_name, ''), COALESCE(party, ''), date, wahlperiode, session, COALESCE(top_title, ''), text FROM speech WHERE id = ?1",
            [sid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .optional()?;
    let Some((speaker, party, date, wp, session, top, text)) = sp else { return Ok(None) };
    let reply: Option<String> = conn
        .query_row(
            "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
            params![sid, p.ref_model(), p.ref_variant(), cfg.prompt_version],
            |r| r.get(0),
        )
        .optional()?;
    let claim = reply
        .and_then(|r| serde_json::from_str::<Value>(&r).ok())
        .and_then(|v| v["claims"].get(idx.parse::<usize>().unwrap_or(usize::MAX)).cloned())
        .unwrap_or(Value::Null);
    let quote = claim["q"].as_str().unwrap_or("");
    let ctx = context(&text, quote);
    let faith = conn
        .query_row(
            "SELECT asserted, faithful, reason, corrected FROM claim_faith WHERE claim_key = ?1 AND ref_model = ?2 AND ref_variant = ?3 AND prompt_version = ?4 AND model = ?5",
            params![key, p.ref_model(), p.ref_variant(), cfg.prompt_version, cfg.faith_model_name()],
            |r| Ok(json!({"asserted": r.get::<_, bool>(0)?, "faithful": r.get::<_, String>(1)?, "reason": r.get::<_, Option<String>>(2)?, "corrected": r.get::<_, Option<String>>(3)?})),
        )
        .optional()?;
    let audit = conn
        .query_row(
            "SELECT rubric_conf, audited_conf, evidence_ok FROM claim_audit WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
            params![key, cm, cv],
            |r| Ok(json!({"rubric": r.get::<_, Option<i64>>(0)?, "audited": r.get::<_, i64>(1)?, "evidence_ok": r.get::<_, bool>(2)?})),
        )
        .optional()?;
    let source = if conn.query_row("SELECT COUNT(*) > 0 FROM sample_claim WHERE claim_key = ?1", [key], |r| r.get(0))? {
        "sample"
    } else if conn.query_row("SELECT COUNT(*) > 0 FROM check_target WHERE speech_id = ?1 AND source = 'manual'", [sid], |r| r.get(0))? {
        "manual"
    } else {
        "new"
    };
    let review = for_alpha(conn, key, &cm, cv);
    let value_nums = crate::claimaudit::numbers(value.as_deref().unwrap_or(""));
    let srcs: Vec<Value> = serde_json::from_str(&sources).unwrap_or_default();
    let srcs: Vec<Value> = srcs
        .into_iter()
        .map(|mut s| {
            let url = s["url"].as_str().unwrap_or("").to_string();
            let cached: Option<(i64, String)> =
                conn.query_row("SELECT status, text FROM source_cache WHERE url = ?1", [&url], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
            let tier = s["tier"].as_str().unwrap_or("").to_string();
            let audit = match cached {
                None => json!({"fetched": null, "value_found": null, "quote_found": null}),
                Some((status, page)) => {
                    let ok = (200..400).contains(&status) && !page.is_empty();
                    let vf = ok && tier != "sonstige" && value_nums.iter().any(|n| crate::claimaudit::has_number(&page, n));
                    let qf = s["evidence_quote"].as_str().filter(|q| !q.trim().is_empty()).map(|q| ok && crate::claimaudit::quote_found(&page, q));
                    json!({"fetched": ok, "status": status, "value_found": vf, "quote_found": qf})
                }
            };
            let after = s["published"].as_str().and_then(crate::claimaudit::pub_date).map(|d| {
                if d.ends_with("-00-00") { d[..4] > date[..4.min(date.len())] } else { d.as_str() > date.as_str() }
            });
            s["audit"] = audit;
            s["after_speech"] = json!(after);
            s
        })
        .collect();
    Ok(Some(json!({
        "claim_key": key, "source": source,
        "speech": {"id": sid, "speaker": speaker, "party": party, "date": date, "wp": wp, "session": session, "top": top,
                   "bloc": crate::interactions::bloc_on(&party, &date), "protocol_url": protocol_url(wp, session)},
        "q": quote,
        "context": ctx.as_ref().map(|(b, m, a)| json!({"before": b, "quote": m, "after": a})),
        "quote_found": ctx.is_some(),
        "claim": {"c": claim["c"], "t": claim["t"], "num": claim["num"], "src": claim["src"]},
        "faith": faith,
        "ai": {"verdict": verdict, "value": value, "note": note, "confidence": conf, "confidence_reason": reason,
               "known_at_speech": raw["known_at_speech"], "ref_period": raw["ref_period"], "reused_from": raw["reused_from"],
               "model": cm, "version": cv, "rubric": audit.as_ref().map(|a| a["rubric"].clone()), "audited": audit.as_ref().map(|a| a["audited"].clone()),
               "evidence_ok": audit.as_ref().map(|a| a["evidence_ok"].clone())},
        "sources": srcs,
        "review": review,
    })))
}

fn review_json(action: String, verdict: Option<String>, note: Option<String>, source_url: Option<String>, at: String, ai_verdict: Option<String>, ai_audited: Option<i64>) -> Value {
    json!({"action": action, "verdict": verdict, "note": note, "source_url": source_url, "reviewed_at": at, "ai_verdict": ai_verdict, "ai_audited": ai_audited})
}

// --- save ----------------------------------------------------------------------------------------

/// Validate and upsert one review. Err = (HTTP status, message).
pub fn save(conn: &Connection, cfg: &Config, key: &str, body: &Value) -> std::result::Result<Value, (u16, String)> {
    let s = |k: &str| body.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty());
    let action = s("action").ok_or((400, "action: one of confirm, correct, bad_extraction, not_checkable, skip".to_string()))?;
    if !ACTIONS.contains(&action) {
        return Err((400, format!("unknown action {action:?}")));
    }
    let (mut verdict, note, url) = (s("verdict"), s("note"), s("source_url"));
    if action == "correct" {
        match verdict {
            Some(v) if VERDICTS.contains(&v) => {}
            _ => return Err((400, format!("verdict: one of {}", VERDICTS.join(", ")))),
        }
        if note.is_none() {
            return Err((400, "a correction needs a note".into()));
        }
    } else {
        verdict = None;
    }
    if let Some(u) = url {
        let ok = (u.starts_with("http://") && u.len() > 7) || (u.starts_with("https://") && u.len() > 8);
        if !ok || u.chars().any(char::is_whitespace) {
            return Err((400, "source_url must be an http(s) URL".into()));
        }
    }
    let ie = |e: anyhow::Error| (500, format!("{e:#}"));
    let re = |e: rusqlite::Error| (500, e.to_string());
    ensure_table(conn).map_err(ie)?;
    crate::claimaudit::ensure_tables(conn).map_err(ie)?;
    let (cm, cv) = (cfg.check_model_name(), cfg.check_version);
    let snap: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT k.verdict, (SELECT audited_conf FROM claim_audit a WHERE a.claim_key = k.claim_key AND a.model = k.model AND a.version = k.version)
             FROM claim_check k WHERE k.claim_key = ?1 AND k.model = ?2 AND k.version = ?3",
            params![key, cm, cv],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(re)?;
    let Some((ai_verdict, ai_audited)) = snap else { return Err((404, format!("no check result for {key} ({cm} v{cv})"))) };
    let at = crate::fetch::now_iso();
    conn.execute(
        "INSERT INTO claim_review(claim_key, check_model, check_version, ai_verdict, ai_audited, action, verdict, note, source_url, reviewed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(claim_key, check_model, check_version) DO UPDATE SET ai_verdict = excluded.ai_verdict, ai_audited = excluded.ai_audited,
           action = excluded.action, verdict = excluded.verdict, note = excluded.note, source_url = excluded.source_url, reviewed_at = excluded.reviewed_at",
        params![key, cm, cv, ai_verdict, ai_audited, action, verdict, note, url, at],
    )
    .map_err(re)?;
    let mut out = review_json(action.into(), verdict.map(Into::into), note.map(Into::into), url.map(Into::into), at, Some(ai_verdict), ai_audited);
    out["claim_key"] = json!(key);
    Ok(out)
}

// --- agreement -----------------------------------------------------------------------------------

#[derive(Default, Clone, Copy)]
struct Tally {
    agree: i64,
    disagree: i64,
    bad: i64,
    unchk: i64,
}

impl Tally {
    fn add(&mut self, action: &str) {
        match action {
            "confirm" => self.agree += 1,
            "correct" => self.disagree += 1,
            "bad_extraction" => self.bad += 1,
            "not_checkable" => self.unchk += 1,
            _ => {}
        }
    }
    /// `n` counts every non-skip review; `rate` = agree / (agree + disagree).
    fn json(&self, label: Value) -> Value {
        let judged = self.agree + self.disagree;
        json!({"label": label, "n": judged + self.bad + self.unchk, "agree": self.agree, "disagree": self.disagree,
               "bad_extraction": self.bad, "not_checkable": self.unchk, "rate": (judged > 0).then(|| self.agree as f64 / judged as f64)})
    }
}

/// AI-vs-human agreement of the current check pipeline, per audited-confidence bucket and verdict.
pub fn agreement(conn: &Connection, cfg: &Config) -> Result<Value> {
    ensure_table(conn)?;
    let (cm, cv) = (cfg.check_model_name(), cfg.check_version);
    type Row = (String, Option<String>, Option<i64>);
    let rows: Vec<Row> = conn
        .prepare("SELECT action, ai_verdict, ai_audited FROM claim_review WHERE check_model = ?1 AND check_version = ?2 AND action <> 'skip'")?
        .query_map(params![cm, cv], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    const B: [(&str, i64, i64); 4] = [("0–39", 0, 39), ("40–59", 40, 59), ("60–79", 60, 79), ("80–100", 80, 100)];
    let mut buckets = [Tally::default(); 4];
    let mut verdicts: Vec<(String, Tally)> = VERDICTS.iter().map(|v| (v.to_string(), Tally::default())).collect();
    let mut all = Tally::default();
    for (action, v, aud) in &rows {
        all.add(action);
        if let Some(i) = aud.and_then(|a| B.iter().position(|b| a >= b.1 && a <= b.2)) {
            buckets[i].add(action);
        }
        if let Some(t) = verdicts.iter_mut().find(|t| Some(&t.0) == v.as_ref()) {
            t.1.add(action);
        }
    }
    let total_checked: i64 = conn.query_row("SELECT COUNT(*) FROM claim_check WHERE model = ?1 AND version = ?2", params![cm, cv], |r| r.get(0))?;
    let skipped: i64 = conn.query_row("SELECT COUNT(*) FROM claim_review WHERE check_model = ?1 AND check_version = ?2 AND action = 'skip'", params![cm, cv], |r| r.get(0))?;
    Ok(json!({
        "overall": all.json(json!("alle")),
        "buckets": B.iter().zip(buckets).map(|(b, t)| t.json(json!(b.0))).collect::<Vec<_>>(),
        "verdicts": verdicts.into_iter().map(|(v, t)| t.json(json!(v))).collect::<Vec<_>>(),
        "skipped": skipped, "checked": total_checked,
    }))
}

// --- merge into the public alpha data -------------------------------------------------------------

/// Stored review of a claim for the given check model and version, if any.
pub fn for_alpha(conn: &Connection, key: &str, model: &str, version: i64) -> Option<Value> {
    let get = |k: &str| {
        conn.query_row(
            "SELECT action, verdict, note, source_url, reviewed_at, ai_verdict, ai_audited FROM claim_review WHERE claim_key = ?1 AND check_model = ?2 AND check_version = ?3",
            params![k, model, version],
            |r| Ok(review_json(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
        )
        .ok()
    };
    // M9: a reused check inherits the review of its donor — except "bad extraction" and "skip",
    // which are about the donor's own extraction, not about the (shared) verdict.
    get(key).or_else(|| {
        let donor = crate::reuse::donor_of(conn, key, model, version)?;
        get(&donor).filter(|r| !matches!(r["action"].as_str(), Some("bad_extraction" | "skip")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT1: &str = "Erster Satz der Rede. Zweiter Satz mit Inhalt. Dritter Satz. Die Arbeitslosigkeit lag 2024 bei 6,0 Prozent, sagte der Minister. Fünfter Satz. Sechster Satz. Siebter Satz. Achter Satz.";
    const TEXT2: &str = "Wir haben 3 Millionen Wohnungen gebaut. Danach kam nichts mehr.";

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA).unwrap();
        crate::nightrun::ensure_tables(&c).unwrap();
        crate::claimaudit::ensure_tables(&c).unwrap();
        c
    }

    fn put_speech(c: &Connection, id: &str, party: &str, date: &str, text: &str, claims: &[(&str, &str)]) {
        c.execute(
            "INSERT INTO speech(id, rede_id, source, wahlperiode, session, date, speaker_name, party, top_title, text)
             VALUES (?1, ?1, 'bt-xml', 21, 7, ?2, 'Erika Muster', ?3, 'Haushalt', ?4)",
            params![id, date, party, text],
        )
        .unwrap();
        let reply = json!({"claims": claims.iter().map(|(q, cl)| json!({"q": q, "c": cl, "t": "statistik", "num": true, "src": ""})).collect::<Vec<_>>()});
        c.execute(
            "INSERT INTO claim_pilot VALUES (?1, 'claude-cli/haiku', 1, 'batch5', 100, 1, 1, 0, NULL, 1.0, ?2, '2025-01-01T00:00:00Z')",
            params![id, reply.to_string()],
        )
        .unwrap();
    }

    /// key, verdict, model confidence, audited, evidence, faith ("ja" | "nein")
    fn put_check(c: &Connection, key: &str, verdict: &str, conf: i64, audited: i64, evidence: bool, faith: &str) {
        let src = json!([{"title": "Destatis", "url": "https://example.org/a", "publisher": "Destatis", "tier": "amtlich", "published": "2024-01-01",
                          "read": "volltext", "evidence_quote": "Die Arbeitslosenquote betrug 2024 genau 6,0 Prozent im Jahresdurchschnitt"}]);
        c.execute(
            "INSERT INTO claim_check(claim_key, model, version, verdict, value, sources, note, confidence, confidence_reason, created_at)
             VALUES (?1, 'claude-cli/haiku', 5, ?2, '6,0 %', ?3, 'Notiz', ?4, 'Grund', '2025-01-02T00:00:00Z')",
            params![key, verdict, src.to_string(), conf],
        )
        .unwrap();
        c.execute("INSERT INTO claim_audit VALUES (?1, 'claude-cli/haiku', 5, 1, 1, 0, 0, 1, 1, 1, ?2, ?3, ?3, ?4)", params![key, evidence, conf, audited]).unwrap();
        c.execute(
            "INSERT INTO claim_faith VALUES (?1, 'claude-cli/haiku', 'batch5', 1, 'claude-cli/haiku', 1, ?2, 'r', NULL, '2025-01-03T00:00:00Z')",
            params![key, faith],
        )
        .unwrap();
    }

    fn fixture() -> Connection {
        let c = db();
        put_speech(&c, "s1", "SPD", "2025-10-01", TEXT1, &[("Die Arbeitslosigkeit lag 2024 bei 6,0 Prozent", "AL 2024 6,0 %"), ("Zweiter Satz mit Inhalt", "x")]);
        put_speech(&c, "s2", "AfD", "2025-09-01", TEXT2, &[("Wir haben 3 Millionen Wohnungen gebaut", "y"), ("Danach kam nichts mehr", "z")]);
        put_check(&c, "s1#0", "widerlegt", 90, 85, true, "ja");
        put_check(&c, "s1#1", "bestätigt", 70, 30, false, "ja");
        put_check(&c, "s2#0", "ungenau", 50, 55, true, "ja");
        put_check(&c, "s2#1", "bestätigt", 80, 70, true, "nein");
        c
    }

    fn q(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn keys(c: &Connection, pairs: &[(&str, &str)]) -> Vec<String> {
        let cfg = Config::load(c).unwrap();
        list(c, &cfg, &q(pairs)).unwrap()["cards"].as_array().unwrap().iter().map(|x| x["claim_key"].as_str().unwrap().to_string()).collect()
    }

    fn card_of(c: &Connection, cfg: &Config, k: &str) -> Value {
        card(c, cfg, k).unwrap().unwrap()
    }

    #[test]
    fn context_two_sentences_each_side() {
        let (b, m, a) = context(TEXT1, "die arbeitslosigkeit lag 2024 bei 6,0 prozent").unwrap();
        assert_eq!(m, "Die Arbeitslosigkeit lag 2024 bei 6,0 Prozent");
        assert_eq!(b, "Zweiter Satz mit Inhalt. Dritter Satz. ");
        assert_eq!(a, ", sagte der Minister. Fünfter Satz. Sechster Satz.");
    }

    #[test]
    fn context_at_start_end_and_missing() {
        let (b, m, a) = context(TEXT1, "Erster Satz der Rede").unwrap();
        assert_eq!((b.as_str(), m.as_str()), ("", "Erster Satz der Rede"));
        assert_eq!(a, ". Zweiter Satz mit Inhalt. Dritter Satz.");
        let (b, m, a) = context(TEXT1, "Achter Satz").unwrap();
        assert_eq!((m.as_str(), a.as_str()), ("Achter Satz", "."));
        assert!(b.starts_with("Sechster Satz."));
        assert!(context(TEXT1, "Das steht nicht in der Rede").is_none());
        assert!(context(TEXT1, "").is_none());
    }

    #[test]
    fn card_has_context_flag_and_source_audit() {
        let c = fixture();
        let cfg = Config::load(&c).unwrap();
        let k = card_of(&c, &cfg, "s1#0");
        assert_eq!(k["quote_found"], true);
        assert!(k["context"]["after"].as_str().unwrap().contains("Minister"));
        assert_eq!(k["speech"]["protocol_url"], "https://dserver.bundestag.de/btp/21/21007.pdf");
        assert_eq!(k["ai"]["audited"], 85);
        assert_eq!(k["faith"]["faithful"], "ja");
        // not in source_cache: audit unknown
        assert!(k["sources"][0]["audit"]["fetched"].is_null());
        c.execute("INSERT INTO source_cache VALUES ('https://example.org/a', 200, 'html', 'die arbeitslosenquote betrug 2024 genau 6.0 prozent im jahresdurchschnitt', 'x')", []).unwrap();
        let k = card_of(&c, &cfg, "s1#0");
        assert_eq!(k["sources"][0]["audit"]["fetched"], true);
        assert_eq!(k["sources"][0]["audit"]["quote_found"], true);
        assert_eq!(k["sources"][0]["after_speech"], false);
        // a quote that is not in the speech: no context, flag false
        c.execute("UPDATE claim_pilot SET reply = replace(reply, 'Zweiter Satz mit Inhalt', 'Frei erfunden') WHERE speech_id = 's1'", []).unwrap();
        let k = card_of(&c, &cfg, "s1#1");
        assert_eq!(k["quote_found"], false);
        assert!(k["context"].is_null());
    }

    #[test]
    fn sort_orders() {
        let c = fixture();
        assert_eq!(keys(&c, &[]), ["s1#1", "s2#0", "s2#1", "s1#0"]); // audited ascending (default)
        assert_eq!(keys(&c, &[("order", "desc")]), ["s1#0", "s2#1", "s2#0", "s1#1"]);
        assert_eq!(keys(&c, &[("sort", "model")]), ["s2#0", "s1#1", "s2#1", "s1#0"]);
        assert_eq!(keys(&c, &[("sort", "date")]), ["s1#0", "s1#1", "s2#0", "s2#1"]); // newest first
        assert_eq!(keys(&c, &[("sort", "date"), ("order", "asc")]), ["s2#0", "s2#1", "s1#0", "s1#1"]);
        // risk: widerlegt first, then audited descending
        assert_eq!(keys(&c, &[("sort", "risk")]), ["s1#0", "s2#1", "s2#0", "s1#1"]);
        let cfg = Config::load(&c).unwrap();
        assert!(list(&c, &cfg, &q(&[("sort", "bogus")])).is_err());
    }

    #[test]
    fn filters_paging_and_review_state() {
        let c = fixture();
        assert_eq!(keys(&c, &[("party", "AfD")]), ["s2#0", "s2#1"]);
        assert_eq!(keys(&c, &[("wp", "20")]).len(), 0);
        assert_eq!(keys(&c, &[("wp", "21")]).len(), 4);
        assert_eq!(keys(&c, &[("bloc", "Regierung")]), ["s1#1", "s1#0"]);
        assert_eq!(keys(&c, &[("bloc", "Opposition")]), ["s2#0", "s2#1"]);
        assert_eq!(keys(&c, &[("verdict", "widerlegt")]), ["s1#0"]);
        assert_eq!(keys(&c, &[("faith", "failed")]), ["s2#1"]);
        assert_eq!(keys(&c, &[("faith", "passed")]).len(), 3);
        assert_eq!(keys(&c, &[("shown", "yes")]), ["s1#0"]); // gate 60 + evidence + faithful
        assert_eq!(keys(&c, &[("shown", "no")]).len(), 3);
        c.execute("INSERT INTO sample_claim VALUES ('s2#0', 'AfD', 1)", []).unwrap();
        c.execute("INSERT INTO check_target VALUES ('s1', 'manual', 2)", []).unwrap();
        assert_eq!(keys(&c, &[("source", "sample")]), ["s2#0"]);
        assert_eq!(keys(&c, &[("source", "manual")]), ["s1#1", "s1#0"]);
        assert_eq!(keys(&c, &[("source", "new")]), ["s2#1"]);
        let cfg = Config::load(&c).unwrap();
        let p = list(&c, &cfg, &q(&[("limit", "2"), ("offset", "1")])).unwrap();
        assert_eq!((p["total"].as_i64(), p["cards"].as_array().unwrap().len()), (Some(4), 2));
        // reviewed claims leave the default list; a human-confirmed claim counts as shown
        save(&c, &cfg, "s1#1", &json!({"action": "confirm"})).unwrap();
        save(&c, &cfg, "s2#0", &json!({"action": "skip"})).unwrap();
        assert_eq!(keys(&c, &[]), ["s2#1", "s1#0"]);
        assert_eq!(keys(&c, &[("reviewed", "yes")]), ["s1#1"]);
        assert_eq!(keys(&c, &[("reviewed", "skipped")]), ["s2#0"]);
        assert_eq!(keys(&c, &[("reviewed", "all")]).len(), 4);
        assert_eq!(keys(&c, &[("reviewed", "all"), ("shown", "yes")]), ["s1#1", "s1#0"]);
        assert_eq!(card_of(&c, &cfg, "s1#1")["review"]["action"], "confirm");
    }

    #[test]
    fn save_validates_and_upserts_with_snapshot() {
        let c = fixture();
        let cfg = Config::load(&c).unwrap();
        let err = |b: Value| save(&c, &cfg, "s1#0", &b).unwrap_err();
        assert_eq!(err(json!({})).0, 400);
        assert_eq!(err(json!({"action": "nope"})).0, 400);
        assert_eq!(err(json!({"action": "correct", "verdict": "ungenau"})).0, 400); // note missing
        assert_eq!(err(json!({"action": "correct", "verdict": "ungenau", "note": "  "})).0, 400);
        assert_eq!(err(json!({"action": "correct", "verdict": "falsch", "note": "n"})).0, 400);
        assert_eq!(err(json!({"action": "correct", "note": "n"})).0, 400);
        assert_eq!(err(json!({"action": "confirm", "source_url": "ftp://x.de/a"})).0, 400);
        assert_eq!(err(json!({"action": "confirm", "source_url": "javascript:alert(1)"})).0, 400);
        assert_eq!(save(&c, &cfg, "zzz#9", &json!({"action": "confirm"})).unwrap_err().0, 404);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM claim_review", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        let r = save(&c, &cfg, "s1#0", &json!({"action": "correct", "verdict": "ungenau", "note": "Wert ist 6,1 %", "source_url": "https://www.destatis.de/x"})).unwrap();
        assert_eq!((r["action"].as_str(), r["verdict"].as_str(), r["ai_verdict"].as_str(), r["ai_audited"].as_i64()), (Some("correct"), Some("ungenau"), Some("widerlegt"), Some(85)));
        // the AI result changes later; a new review overwrites the row and takes a new snapshot
        c.execute("UPDATE claim_audit SET audited_conf = 40 WHERE claim_key = 's1#0'", []).unwrap();
        let r = save(&c, &cfg, "s1#0", &json!({"action": "confirm", "verdict": "ignored"})).unwrap();
        assert_eq!((r["action"].as_str(), r["ai_audited"].as_i64(), r["verdict"].is_null()), (Some("confirm"), Some(40), true));
        let n: i64 = c.query_row("SELECT COUNT(*) FROM claim_review", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn agreement_buckets() {
        let c = fixture();
        let cfg = Config::load(&c).unwrap();
        save(&c, &cfg, "s1#1", &json!({"action": "correct", "verdict": "widerlegt", "note": "n"})).unwrap(); // audited 30, bestätigt
        save(&c, &cfg, "s2#0", &json!({"action": "confirm"})).unwrap(); // 55, ungenau
        save(&c, &cfg, "s2#1", &json!({"action": "bad_extraction"})).unwrap(); // 70
        save(&c, &cfg, "s1#0", &json!({"action": "skip"})).unwrap(); // not counted
        let a = agreement(&c, &cfg).unwrap();
        assert_eq!(a["overall"]["n"], 3);
        assert_eq!((a["overall"]["agree"].as_i64(), a["overall"]["disagree"].as_i64(), a["overall"]["bad_extraction"].as_i64()), (Some(1), Some(1), Some(1)));
        assert_eq!(a["overall"]["rate"], 0.5);
        let b = a["buckets"].as_array().unwrap();
        assert_eq!(b[0]["label"], "0–39");
        assert_eq!((b[0]["n"].as_i64(), b[0]["disagree"].as_i64()), (Some(1), Some(1)));
        assert_eq!(b[0]["rate"], 0.0);
        assert_eq!((b[1]["n"].as_i64(), b[1]["agree"].as_i64(), b[1]["rate"].as_f64()), (Some(1), Some(1), Some(1.0)));
        assert_eq!((b[2]["n"].as_i64(), b[2]["bad_extraction"].as_i64()), (Some(1), Some(1)));
        assert!(b[2]["rate"].is_null());
        assert_eq!(b[3]["n"], 0);
        let v = a["verdicts"].as_array().unwrap();
        assert_eq!((v[0]["label"].as_str(), v[0]["n"].as_i64()), (Some("bestätigt"), Some(2))); // s1#1 + s2#1
        assert_eq!(a["skipped"], 1);
    }

    fn pilot_speech(id: &str, party: &str, date: &str) -> crate::claims::PilotSpeech {
        crate::claims::PilotSpeech { id: id.into(), wahlperiode: 21, party: party.into(), speaker: "E. Muster".into(), date: date.into(), session: 7, top_title: "T".into(), words: 100, text: String::new() }
    }

    #[test]
    fn alpha_merges_reviews() {
        let c = fixture();
        let cfg = Config::load(&c).unwrap();
        // make all four claims pass the gate so only the review decides
        c.execute("UPDATE claim_audit SET audited_conf = 80, evidence_ok = 1", []).unwrap();
        c.execute("UPDATE claim_faith SET faithful = 'ja'", []).unwrap();
        save(&c, &cfg, "s1#0", &json!({"action": "correct", "verdict": "bestätigt", "note": "Stimmt laut Destatis", "source_url": "https://www.destatis.de/a"})).unwrap();
        save(&c, &cfg, "s1#1", &json!({"action": "bad_extraction"})).unwrap();
        save(&c, &cfg, "s2#0", &json!({"action": "confirm"})).unwrap();
        save(&c, &cfg, "s2#1", &json!({"action": "skip"})).unwrap();
        let set = [pilot_speech("s1", "SPD", "2025-10-01"), pilot_speech("s2", "AfD", "2025-09-01")];
        let v = crate::claims::alpha_json(&c, "haiku", "claude-cli/haiku", "batch5", &set, 5, 60).unwrap();
        let all: Vec<&Value> = v["parties"].as_array().unwrap().iter().flat_map(|p| p["claims"].as_array().unwrap()).collect();
        let get = |k: &str| all.iter().find(|x| x["key"] == k).copied();
        assert!(get("s1#1").is_none(), "bad extraction must not be exported");
        let corr = get("s1#0").unwrap();
        assert_eq!(corr["verdict"], "bestätigt"); // human verdict replaces the AI's 'widerlegt'
        assert_eq!(corr["note"], "Stimmt laut Destatis");
        assert_eq!(corr["human"], true);
        assert_eq!(corr["review"]["state"], "corrected");
        assert_eq!(corr["review"]["source_url"], "https://www.destatis.de/a");
        assert_eq!(corr["ai_suggestion"]["verdict"], "widerlegt");
        assert_eq!(corr["shown"], true);
        let conf = get("s2#0").unwrap();
        assert_eq!((conf["verdict"].as_str(), conf["human"].as_bool(), conf["review"]["state"].as_str()), (Some("ungenau"), Some(true), Some("confirmed")));
        assert!(conf["ai_suggestion"].is_null());
        let unc = get("s2#1").unwrap(); // skipped = unreviewed: AI verdict, labelled unconfirmed
        assert_eq!((unc["human"].as_bool(), unc["review"]["state"].as_str(), unc["shown"].as_bool()), (Some(false), Some("unconfirmed"), Some(true)));
        assert_eq!(v["unconfirmed"], 1);
        assert_eq!(v["shown"], 3);
        let afd = v["parties"].as_array().unwrap().iter().find(|p| p["party"] == "AfD").unwrap();
        assert_eq!((afd["checked"].as_i64(), afd["unconfirmed"].as_i64()), (Some(2), Some(1)));
        // not checkable: human-reviewed, verdict 'nicht prüfbar', AI suggestion kept, not shown
        save(&c, &cfg, "s2#1", &json!({"action": "not_checkable"})).unwrap();
        let v = crate::claims::alpha_json(&c, "haiku", "claude-cli/haiku", "batch5", &set, 5, 60).unwrap();
        let nc = v["parties"].as_array().unwrap().iter().flat_map(|p| p["claims"].as_array().unwrap()).find(|x| x["key"] == "s2#1").unwrap().clone();
        assert_eq!((nc["verdict"].as_str(), nc["human"].as_bool(), nc["shown"].as_bool(), nc["ai_suggestion"]["verdict"].as_str()), (Some("nicht prüfbar"), Some(true), Some(false), Some("bestätigt")));
    }

    #[test]
    fn query_and_percent_decoding() {
        assert_eq!(percent_decode("xml%3AID1%23%32+x"), "xml:ID1#2 x");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%é"), "%zz%é");
        let m = query_map("/api/review?sort=risk&party=B%C3%9CNDNIS%2090%2FDIE%20GR%C3%9CNEN&x=");
        assert_eq!((m["sort"].as_str(), m["party"].as_str()), ("risk", "BÜNDNIS 90/DIE GRÜNEN"));
    }
}

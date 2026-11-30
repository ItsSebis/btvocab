//! Admin page for the nightly fact-check queue (docs/nightly-factcheck-spec.md §6).
//!
//! A tiny single-threaded HTTP server, by default on all interfaces (local network), password
//! protected (src/adminauth.rs: set on first access with a one-time code from the console). Every
//! API request opens its own SQLite connection (the night runner and the daily update write
//! concurrently; WAL).
//! Guards: the Host header must be an IP address, localhost or an `--allow-host` name, with the
//! server's port (DNS rebinding: a foreign site's name is refused), and POST needs
//! `Content-Type: application/json` (a cross-site form cannot send that). The session cookie is
//! SameSite=Strict. Static files (no data) are public; every /api route except the auth routes
//! needs a session.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use crate::{adminauth, adminlive, db, nightly, nightrun, review};

const INDEX_HTML: &str = include_str!("../web/admin/index.html");
const ADMIN_JS: &str = include_str!("../web/admin/admin.js");
const REVIEW_JS: &str = include_str!("../web/admin/review.js");
const LIB_JS: &str = include_str!("../web/lib.js");
const THEME_JS: &str = include_str!("../web/theme.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
const FAVICON: &str = include_str!("../web/favicon.svg");
const LOGIN_HTML: &str = include_str!("../web/admin/login.html");
const LOGIN_JS: &str = include_str!("../web/admin/login.js");

/// Host names accepted besides IP addresses and localhost (`--allow-host`), set once by `serve`.
static ALLOWED_HOSTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// Is `host` (Host header value) an accepted name for this server on `port`?
fn host_ok(host: &str, port: u16) -> bool {
    let (name, p) = match host.rsplit_once(':') {
        Some((n, p)) if !n.ends_with(':') && (n.starts_with('[') || !n.contains(':')) => (n, p),
        _ => return false,
    };
    if p != port.to_string() {
        return false;
    }
    let name = name.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    name == "localhost"
        || name.parse::<std::net::IpAddr>().is_ok()
        || ALLOWED_HOSTS.get().is_some_and(|a| a.iter().any(|h| h.eq_ignore_ascii_case(&name)))
}

/// A response: status, content type, body.
pub struct Resp(pub u16, pub &'static str, pub String);

fn json_resp(code: u16, v: Value) -> Resp {
    Resp(code, "application/json; charset=utf-8", v.to_string())
}
fn err_resp(code: u16, msg: impl std::fmt::Display) -> Resp {
    json_resp(code, json!({"error": msg.to_string()}))
}

/// Request metadata the guards look at.
pub struct Req<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub host: Option<&'a str>,
    pub content_type: Option<&'a str>,
    pub body: &'a str,
}

/// Host + Content-Type guard. `Some(response)` means: reject.
pub fn guard(req: &Req, port: u16) -> Option<Resp> {
    let ok_host = req.host.is_some_and(|h| host_ok(h, port));
    if !ok_host {
        return Some(err_resp(403, "forbidden host"));
    }
    if req.method == "POST" && !req.content_type.is_some_and(|c| c.trim().to_ascii_lowercase().starts_with("application/json")) {
        return Some(err_resp(415, "Content-Type must be application/json"));
    }
    None
}

/// Serve one request. `open` gives a fresh DB connection (only called for /api routes).
pub fn handle(req: &Req, port: u16, open: &dyn Fn() -> Result<Connection>) -> Resp {
    if let Some(r) = guard(req, port) {
        return r;
    }
    let path = req.url.split(['?', '#']).next().unwrap_or("/");
    if req.method == "GET" {
        let stat = |ct: &'static str, body: &str| Resp(200, ct, body.to_string());
        match path {
            "/" | "/index.html" => return stat("text/html; charset=utf-8", INDEX_HTML),
            "/admin.js" => return stat("text/javascript; charset=utf-8", ADMIN_JS),
            "/review.js" => return stat("text/javascript; charset=utf-8", REVIEW_JS),
            "/lib.js" => return stat("text/javascript; charset=utf-8", LIB_JS),
            "/theme.js" => return stat("text/javascript; charset=utf-8", THEME_JS),
            "/style.css" => return stat("text/css; charset=utf-8", STYLE_CSS),
            "/favicon.svg" => return stat("image/svg+xml", FAVICON),
            "/login" => return stat("text/html; charset=utf-8", LOGIN_HTML),
            "/login.js" => return stat("text/javascript; charset=utf-8", LOGIN_JS),
            _ => {}
        }
    }
    if !path.starts_with("/api/") {
        return err_resp(404, "not found");
    }
    let conn = match open() {
        Ok(c) => c,
        Err(e) => return err_resp(500, format!("{e:#}")),
    };
    match (req.method, path) {
        ("GET", "/api/status") => match status_full(&conn) {
            Ok(v) => json_resp(200, v),
            Err(e) => err_resp(500, format!("{e:#}")),
        },
        ("GET", "/api/config") => match nightly::Config::load(&conn) {
            Ok(c) => json_resp(200, nightly::config_json(&c)),
            Err(e) => err_resp(500, format!("{e:#}")),
        },
        ("GET", "/api/review") => match nightly::Config::load(&conn).and_then(|c| review::list(&conn, &c, &review::query_map(req.url))) {
            Ok(v) => json_resp(200, v),
            Err(e) => err_resp(400, format!("{e:#}")),
        },
        ("POST", p) if p.starts_with("/api/review/") => post_review(&conn, &review::percent_decode(&p["/api/review/".len()..]), req.body),
        ("POST", "/api/config") => post_config(&conn, req.body),
        ("POST", "/api/requeue") => post_requeue(&conn, req.body),
        ("POST", "/api/request") => post_request(&conn, req.body),
        ("GET" | "POST", _) => err_resp(404, "not found"),
        _ => err_resp(405, "method not allowed"),
    }
}

fn parse_body(body: &str) -> Result<Value, Resp> {
    serde_json::from_str(body).map_err(|e| err_resp(400, format!("invalid JSON: {e}")))
}

/// JSON value -> the text `nightly::set` parses.
fn as_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Bool(b) => Some(if *b { "1" } else { "0" }.into()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `{field: value, …}`; all or nothing (one transaction). The form calls the window end `until`.
fn post_config(conn: &Connection, body: &str) -> Resp {
    let v = match parse_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(obj) = v.as_object().filter(|o| !o.is_empty()) else {
        return err_resp(400, "expected a JSON object {field: value}");
    };
    let apply = || -> Result<Vec<String>> {
        conn.execute_batch("BEGIN IMMEDIATE")?;
        let mut changed = Vec::new();
        for (k, val) in obj {
            let Some(text) = as_text(val) else { bail!("{k}: expected a number, string or boolean") };
            let field = match k.as_str() {
                "until" => "until_hhmm",
                "start" => "start_hhmm",
                _ => k.as_str(),
            };
            if nightly::set(conn, field, &text, "admin")? {
                changed.push(field.to_string());
            }
        }
        Ok(changed)
    };
    match apply() {
        Ok(changed) => {
            if let Err(e) = conn.execute_batch("COMMIT") {
                return err_resp(500, e);
            }
            match nightly::Config::load(conn) {
                Ok(c) => json_resp(200, json!({"changed": changed, "config": nightly::config_json(&c)})),
                Err(e) => err_resp(500, format!("{e:#}")),
            }
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            err_resp(400, format!("{e:#}"))
        }
    }
}

fn post_review(conn: &Connection, key: &str, body: &str) -> Resp {
    let v = match parse_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let cfg = match nightly::Config::load(conn) {
        Ok(c) => c,
        Err(e) => return err_resp(500, format!("{e:#}")),
    };
    match review::save(conn, &cfg, key, &v) {
        Ok(row) => json_resp(200, row),
        Err((code, msg)) => err_resp(code, msg),
    }
}

fn post_requeue(conn: &Connection, body: &str) -> Resp {
    let v = match parse_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(target) = v.get("target").and_then(as_text) else { return err_resp(400, "target: job id or \"failed\"") };
    match nightly::requeue(conn, &target) {
        Ok(n) => json_resp(200, json!({"requeued": n})),
        Err(e) => err_resp(400, format!("{e:#}")),
    }
}

fn post_request(conn: &Connection, body: &str) -> Resp {
    let v = match parse_body(body) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(arr) = v.get("speech_ids").and_then(Value::as_array) else { return err_resp(400, "speech_ids: array of speech ids") };
    let ids: Vec<String> = arr.iter().filter_map(as_text).filter(|s| !s.is_empty()).take(200).collect();
    if ids.is_empty() {
        return err_resp(400, "no speech ids given");
    }
    let run = || -> Result<Value> {
        nightly::ensure_tables(conn)?;
        let mut known = Vec::new();
        let mut unknown = Vec::new();
        for id in &ids {
            let k: bool = conn.query_row(
                "SELECT COUNT(*) > 0 FROM speech s JOIN metrics m ON m.speech_id = s.id WHERE s.id = ?1",
                [id],
                |r| r.get(0),
            )?;
            if k { known.push(id.clone()) } else { unknown.push(id.clone()) }
        }
        let added = nightly::request_speeches(conn, &known)?;
        if added > 0 {
            let cfg = nightly::Config::load(conn)?;
            nightly::enqueue(conn, &cfg, &crate::fetch::now_iso()[..10])?;
        }
        Ok(json!({"requested": added, "already_requested": known.len() - added, "unknown": unknown}))
    };
    match run() {
        Ok(v) => json_resp(200, v),
        Err(e) => err_resp(500, format!("{e:#}")),
    }
}

// --- Status ---------------------------------------------------------------------------------

fn rows<T>(conn: &Connection, sql: &str, p: impl rusqlite::Params, f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
    Ok(conn.prepare(sql)?.query_map(p, f)?.collect::<rusqlite::Result<_>>()?)
}

fn runner_state(conn: &Connection, cfg: &nightly::Config) -> Result<Value> {
    let open: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, started_at FROM night_run WHERE ended_at IS NULL AND julianday('now') - julianday(started_at) < 10.0 / 24 ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let last: Option<(i64, Option<String>, Option<String>)> = conn
        .query_row("SELECT id, stop_reason, limit_message FROM night_run WHERE ended_at IS NOT NULL ORDER BY id DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .ok();
    Ok(if let Some((id, started)) = open {
        let paused: Option<String> = conn
            .query_row("SELECT started_at FROM night_pause WHERE run_id = ?1 AND ended_at IS NULL ORDER BY rowid DESC LIMIT 1", [id], |r| r.get(0))
            .ok();
        match paused {
            Some(since) => json!({"state": "paused", "run_id": id, "started_at": started, "paused_since": since}),
            None => json!({"state": "running", "run_id": id, "started_at": started}),
        }
    } else {
        let (reason, msg) = last.map(|l| (l.1, l.2)).unwrap_or((None, None));
        let next = adminlive::next_start(conn, cfg, &adminlive::now()).unwrap_or_else(|_| format!("{} Europe/Berlin", cfg.start_hhmm));
        json!({"state": if cfg.frozen { "frozen" } else { "waiting" }, "next_start": next,
               "last_stop_reason": reason, "limit_message": msg})
    })
}

/// Everything the admin page shows, in one JSON document.
pub fn status_full(conn: &Connection) -> Result<Value> {
    nightrun::ensure_tables(conn)?;
    let base = nightly::status(conn)?;
    let cfg = nightly::Config::load(conn)?;
    let p = cfg.pipeline();
    let (rm, rv, pv, fm) = (p.ref_model(), p.ref_variant(), p.prompt_version, cfg.faith_model_name());
    let cm = cfg.check_model_name();

    let nights = rows(
        conn,
        "SELECT id, started_at, ended_at, stop_reason, calls, cost_equiv, input_tokens, output_tokens, done_extract, done_faith, done_check,
                failed, limit_message, paused_seconds, cli_version FROM night_run ORDER BY id DESC LIMIT 14",
        [],
        |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "started_at": r.get::<_, Option<String>>(1)?, "ended_at": r.get::<_, Option<String>>(2)?,
                "stop_reason": r.get::<_, Option<String>>(3)?, "calls": r.get::<_, Option<i64>>(4)?, "cost_equiv": r.get::<_, Option<f64>>(5)?,
                "input_tokens": r.get::<_, Option<i64>>(6)?, "output_tokens": r.get::<_, Option<i64>>(7)?,
                "done_extract": r.get::<_, Option<i64>>(8)?, "done_faith": r.get::<_, Option<i64>>(9)?, "done_check": r.get::<_, Option<i64>>(10)?,
                "failed": r.get::<_, Option<i64>>(11)?, "limit_message": r.get::<_, Option<String>>(12)?,
                "paused_seconds": r.get::<_, Option<f64>>(13)?, "cli_version": r.get::<_, Option<String>>(14)?,
                "budget": cfg.budget}))
        },
    )?;
    let weekly_spend: f64 = conn.query_row(
        "SELECT COALESCE(SUM(cost_equiv), 0) FROM night_run WHERE julianday(started_at) >= julianday('now') - 7",
        [],
        |r| r.get(0),
    )?;

    // Progress per WP: eligible, extracted, faith-checked speeches, checked claims by source.
    let elig = nightly::eligible(conn)?;
    let ext = nightly::extracted(conn, &cfg)?;
    let wp_of: HashMap<&str, i64> = elig.iter().map(|e| (e.id.as_str(), e.wp)).collect();
    let speech_id = |k: &str| k.split('#').next().unwrap_or(k).to_string();
    let faith_speeches: HashSet<String> = rows(
        conn,
        "SELECT DISTINCT claim_key FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4",
        params![rm, rv, pv, fm],
        |r| r.get::<_, String>(0),
    )?
    .iter()
    .map(|k| speech_id(k))
    .collect();
    let faith_jobs: HashSet<String> = rows(conn, "SELECT item FROM job WHERE stage = 'faith' AND version = ?1", [cfg.v_faith()], |r| r.get(0))?.into_iter().collect();
    let checked: Vec<String> = rows(conn, "SELECT claim_key FROM claim_check WHERE model = ?1 AND version = ?2", params![cm, cfg.check_version], |r| r.get(0))?;
    let sample_keys: HashSet<String> = rows(conn, "SELECT claim_key FROM sample_claim", [], |r| r.get(0))?.into_iter().collect();
    let mut tsrc: HashMap<String, Vec<String>> = HashMap::new();
    for (sid, src) in rows(conn, "SELECT speech_id, source FROM check_target", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        tsrc.entry(sid).or_default().push(src);
    }
    let sample_total_per_wp: HashMap<i64, i64> = {
        let mut m = HashMap::new();
        for e in &elig {
            // strata = party × WP with at least one eligible speech
            m.entry((e.party.as_str(), e.wp)).or_insert(e.wp);
        }
        let mut per: HashMap<i64, i64> = HashMap::new();
        for ((_, wp), _) in m {
            *per.entry(wp).or_default() += cfg.sample_per_stratum;
        }
        per
    };
    #[derive(Default)]
    struct W {
        eligible: i64,
        extracted: i64,
        faith_total: i64,
        faith_done: i64,
        sample: i64,
        new: i64,
        manual: i64,
    }
    let mut wps: std::collections::BTreeMap<i64, W> = nightly::BACKLOG_WPS.iter().map(|w| (*w, W::default())).collect();
    for e in &elig {
        let w = wps.entry(e.wp).or_default();
        w.eligible += 1;
        if ext.contains_key(&e.id) {
            w.extracted += 1;
        }
        if faith_speeches.contains(&e.id) {
            w.faith_done += 1;
            w.faith_total += 1;
        } else if faith_jobs.contains(&e.id) {
            w.faith_total += 1;
        }
    }
    for k in &checked {
        let sid = speech_id(k);
        let Some(&wp) = wp_of.get(sid.as_str()) else { continue };
        let w = wps.entry(wp).or_default();
        let src = tsrc.get(&sid);
        if sample_keys.contains(k) {
            w.sample += 1;
        } else if src.is_some_and(|s| s.iter().any(|x| x == "manual")) {
            w.manual += 1;
        } else {
            w.new += 1;
        }
    }
    let progress: Vec<Value> = wps
        .iter()
        .map(|(wp, w)| {
            json!({"wp": wp, "eligible": w.eligible, "extracted": w.extracted,
                   "faith_total": w.faith_total, "faith_done": w.faith_done,
                   "checked_sample": w.sample, "sample_target": sample_total_per_wp.get(wp).copied().unwrap_or(0),
                   "checked_new": w.new, "checked_manual": w.manual})
        })
        .collect();

    // Quality.
    let faith_mix = rows(
        conn,
        "SELECT asserted, faithful, COUNT(*) FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4 GROUP BY 1, 2",
        params![rm, rv, pv, fm],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)),
    )?;
    let faith_all: i64 = faith_mix.iter().map(|x| x.2).sum();
    let faith_pass: i64 = faith_mix.iter().filter(|x| x.0 != 0 && x.1 == "ja").map(|x| x.2).sum();
    let verdicts = rows(
        conn,
        "SELECT verdict, COUNT(*) FROM claim_check WHERE model = ?1 AND version = ?2 GROUP BY 1 ORDER BY 2 DESC",
        params![cm, cfg.check_version],
        |r| Ok(json!({"verdict": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?})),
    )?;
    let audit = {
        let has: bool = conn.query_row("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type='table' AND name='claim_audit'", [], |r| r.get(0))?;
        if has {
            conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(evidence_ok), 0), COALESCE(AVG(audited_conf), 0), COALESCE(SUM(audited_conf >= 60), 0)
                 FROM claim_audit WHERE model = ?1 AND version = ?2",
                params![cm, cfg.check_version],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?, r.get::<_, i64>(3)?)),
            )
            .ok()
            .filter(|a| a.0 > 0)
            .map(|a| json!({"n": a.0, "evidence_ok": a.1, "evidence_rate": a.1 as f64 / a.0 as f64, "mean_audited_conf": a.2, "shown_on_site": a.3}))
        } else {
            None
        }
    };
    let quality = json!({
        "faith": {"n": faith_all, "passed": faith_pass, "rate": (faith_all > 0).then(|| faith_pass as f64 / faith_all as f64),
                  "mix": faith_mix.iter().map(|x| json!({"asserted": x.0 != 0, "faithful": x.1, "n": x.2})).collect::<Vec<_>>()},
        "verdicts": verdicts, "check_model": cm, "check_version": cfg.check_version, "audit": audit,
    });

    let log = rows(
        conn,
        "SELECT at, field, old, new, reason FROM night_config_log ORDER BY rowid DESC LIMIT 30",
        [],
        |r| Ok(json!({"at": r.get::<_, String>(0)?, "field": r.get::<_, String>(1)?, "old": r.get::<_, Option<String>>(2)?, "new": r.get::<_, Option<String>>(3)?, "reason": r.get::<_, Option<String>>(4)?})),
    )?;
    let pauses = rows(
        conn,
        "SELECT run_id, started_at, ended_at, seconds FROM night_pause ORDER BY rowid DESC LIMIT 20",
        [],
        |r| Ok(json!({"run_id": r.get::<_, i64>(0)?, "started_at": r.get::<_, String>(1)?, "ended_at": r.get::<_, Option<String>>(2)?, "seconds": r.get::<_, Option<f64>>(3)?})),
    )?;
    let mut pending = [[0i64; 4]; 3];
    for c in base["counts"].as_array().into_iter().flatten() {
        if c["status"] == "pending" || c["status"] == "running" {
            let s = ["extract", "faith", "check"].iter().position(|x| c["stage"] == *x);
            let pr = c["priority"].as_i64().unwrap_or(0);
            if let (Some(s), 1..=4) = (s, pr) {
                pending[s][(pr - 1) as usize] += c["n"].as_i64().unwrap_or(0);
            }
        }
    }
    let queue: Vec<Value> = ["extract", "faith", "check"]
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"stage": s, "p1": pending[i][0], "p2": pending[i][1], "p3": pending[i][2], "p4": pending[i][3]}))
        .collect();

    // ETA as a range: remaining / (best and worst of the median-ish nights of the last 7 with output).
    let mut eta = serde_json::Map::new();
    for (i, stage) in ["extract", "faith", "check"].into_iter().enumerate() {
        let col = ["done_extract", "done_faith", "done_check"][i];
        let per: Vec<f64> = rows(conn, &format!("SELECT COALESCE({col}, 0) FROM night_run ORDER BY id DESC LIMIT 7"), [], |r| r.get(0))?
            .into_iter()
            .filter(|x: &f64| *x > 0.0)
            .collect();
        let remaining = base["eta"][stage]["remaining"].as_i64().unwrap_or(0);
        let (lo, hi) = if per.is_empty() {
            (None, None)
        } else {
            let mut s = per.clone();
            s.sort_by(|a, b| a.total_cmp(b));
            // optimistic = 75th percentile throughput, pessimistic = 25th percentile
            let q = |f: f64| s[((s.len() - 1) as f64 * f).round() as usize];
            (Some(remaining as f64 / q(0.75)), Some(remaining as f64 / q(0.25)))
        };
        eta.insert(stage.into(), json!({"remaining": remaining, "nights_lo": lo, "nights_hi": hi, "nights_observed": per.len()}));
    }

    Ok(json!({
        "now": crate::fetch::now_iso(),
        "runner": runner_state(conn, &cfg)?,
        "config": nightly::config_json(&cfg),
        "config_log": log,
        "nights": nights,
        "weekly": {"spend": weekly_spend, "cap": cfg.weekly_cap, "ceiling": cfg.weekly_ceiling},
        "progress": progress,
        "queue": queue,
        "failed": base["failed"],
        "stale": base["stale"],
        "reuse": base["reuse"],
        "eta": eta,
        "quality": quality,
        "review": review::agreement(conn, &cfg)?,
        "pauses": pauses,
        "versions": nightly::config_json(&cfg)["versions"],
    }))
}

// --- Server ---------------------------------------------------------------------------------

/// `btvocab admin`: block serving requests on 127.0.0.1:<port>.
pub fn serve(data_dir: &Path, bind: &str, port: u16, allow_hosts: Vec<String>, reset_password: bool) -> Result<()> {
    let db_path: PathBuf = db::db_path(data_dir);
    let mut auth = {
        let conn = db::open(&db_path)?;
        nightrun::ensure_tables(&conn)?;
        if reset_password {
            let had = adminauth::reset(&conn)?;
            eprintln!("admin page: password {}", if had { "deleted — the next access sets a new one" } else { "was not set" });
        }
        adminauth::Auth::new(&conn)?
    };
    let _ = ALLOWED_HOSTS.set(allow_hosts.iter().map(|h| h.to_ascii_lowercase()).collect());
    let server = tiny_http::Server::http(format!("{bind}:{port}")).map_err(|e| anyhow::anyhow!("cannot bind {bind}:{port}: {e}"))?;
    let shown = if bind == "0.0.0.0" || bind == "::" { "<IP of this machine>" } else { bind };
    eprintln!("admin page: http://{shown}:{port}/  (password protected; Ctrl-C to stop)");
    if !allow_hosts.is_empty() {
        eprintln!("admin page: also reachable by name: {}", allow_hosts.join(", "));
    }
    let open = || db::open(&db_path);
    for mut rq in server.incoming_requests() {
        let mut body = String::new();
        {
            use std::io::Read;
            let _ = rq.as_reader().take(1 << 20).read_to_string(&mut body);
        }
        let hdr = |name: &'static str| rq.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string());
        let (host, ct, cookie) = (hdr("Host"), hdr("Content-Type"), hdr("Cookie"));
        let method = rq.method().as_str().to_string();
        let url = rq.url().to_string();
        let path = url.split(['?', '#']).next().unwrap_or("/").to_string();
        let req = Req { method: &method, url: &url, host: host.as_deref(), content_type: ct.as_deref(), body: &body };
        let token = adminauth::cookie_token(cookie.as_deref());
        let now = std::time::Instant::now();
        let mut set_cookie = None;
        let mut location = None;
        let resp = if let Some(r) = guard(&req, port) {
            r
        } else if let Some(a) = path.starts_with("/api/").then(|| open().ok().and_then(|c| auth.route(&c, &method, &path, &body, token, now))).flatten() {
            set_cookie = a.set_cookie;
            json_resp(a.code, a.body)
        } else if path.starts_with("/api/") && !auth.logged_in(token, now) {
            err_resp(401, "login required")
        } else if let Some((code, v)) = match (method.as_str(), path.as_str()) {
            // live panel and manual start/stop (need the data dir, so not in `handle`)
            ("GET", "/api/live") => Some(open().and_then(|c| adminlive::live(&c, &adminlive::now())).map_or_else(|e| (500, json!({"error": format!("{e:#}")})), |v| (200, v))),
            ("POST", "/api/start") => Some(open().map_or_else(|e| (500, json!({"error": format!("{e:#}")})), |c| adminlive::start(&c, data_dir, &body))),
            ("POST", "/api/stop") => Some(open().map_or_else(|e| (500, json!({"error": format!("{e:#}")})), |c| adminlive::stop(&c))),
            _ => None,
        } {
            json_resp(code, v)
        } else if method == "GET" && (path == "/" || path == "/index.html") && !auth.logged_in(token, now) {
            location = Some("/login");
            Resp(303, "text/plain; charset=utf-8", "login required".into())
        } else {
            handle(&req, port, &open)
        };
        let mut r = tiny_http::Response::from_string(resp.2).with_status_code(resp.0);
        r.add_header(tiny_http::Header::from_bytes("Content-Type", resp.1).unwrap());
        r.add_header(tiny_http::Header::from_bytes("Cache-Control", "no-store").unwrap());
        r.add_header(tiny_http::Header::from_bytes("X-Content-Type-Options", "nosniff").unwrap());
        r.add_header(tiny_http::Header::from_bytes("X-Frame-Options", "DENY").unwrap());
        r.add_header(tiny_http::Header::from_bytes("Referrer-Policy", "no-referrer").unwrap());
        if let Some(c) = set_cookie {
            r.add_header(tiny_http::Header::from_bytes("Set-Cookie", c.as_bytes()).unwrap());
        }
        if let Some(l) = location {
            r.add_header(tiny_http::Header::from_bytes("Location", l).unwrap());
        }
        let _ = rq.respond(r);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA).unwrap();
        nightrun::ensure_tables(&c).unwrap();
        c
    }

    fn req<'a>(method: &'a str, url: &'a str, ct: Option<&'a str>, body: &'a str) -> Req<'a> {
        Req { method, url, host: Some("127.0.0.1:8787"), content_type: ct, body }
    }

    #[test]
    fn status_shape() {
        let c = mem();
        let v = status_full(&c).unwrap();
        for k in [
            "now", "runner", "config", "config_log", "nights", "weekly", "progress", "queue", "failed", "eta", "quality", "pauses", "versions",
        ] {
            assert!(v.get(k).is_some(), "missing {k}");
        }
        assert_eq!(v["runner"]["state"], "waiting");
        assert_eq!(v["progress"].as_array().unwrap().len(), 4);
        assert_eq!(v["queue"].as_array().unwrap().len(), 3);
        assert_eq!(v["weekly"]["cap"], 60.0);
        assert!(v["quality"]["faith"]["rate"].is_null());
        assert!(v["quality"]["audit"].is_null());
    }

    #[test]
    fn runner_states() {
        let c = mem();
        let now = crate::fetch::now_iso();
        c.execute("INSERT INTO night_run(id, started_at) VALUES (1, ?1)", [&now]).unwrap();
        assert_eq!(status_full(&c).unwrap()["runner"]["state"], "running");
        c.execute("INSERT INTO night_pause(run_id, started_at) VALUES (1, ?1)", [&now]).unwrap();
        assert_eq!(status_full(&c).unwrap()["runner"]["state"], "paused");
        // a stale open run (killed) does not count as running
        c.execute("UPDATE night_run SET started_at = '2020-01-01T00:00:00Z'", []).unwrap();
        c.execute("DELETE FROM night_pause", []).unwrap();
        assert_eq!(status_full(&c).unwrap()["runner"]["state"], "waiting");
    }

    #[test]
    fn config_post_validation() {
        let c = mem();
        let r = post_config(&c, r#"{"budget": 12.5, "pause_when_active": false, "until": "09:30"}"#);
        assert_eq!(r.0, 200, "{}", r.2);
        let cfg = nightly::Config::load(&c).unwrap();
        assert_eq!((cfg.budget, cfg.pause_when_active, cfg.until_hhmm.as_str()), (12.5, false, "09:30"));
        // bad value: 400, and nothing of the same request is applied
        let r = post_config(&c, r#"{"weekly_cap": 99, "check_share": 3}"#);
        assert_eq!(r.0, 400);
        assert!(r.2.contains("check_share"));
        assert_eq!(nightly::Config::load(&c).unwrap().weekly_cap, 60.0);
        assert_eq!(post_config(&c, r#"{"nope": 1}"#).0, 400);
        assert_eq!(post_config(&c, "not json").0, 400);
        assert_eq!(post_config(&c, "[]").0, 400);
        let n: i64 = c.query_row("SELECT COUNT(*) FROM night_config_log WHERE reason = 'admin'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 3);
    }

    #[test]
    fn requeue_and_request() {
        let c = mem();
        nightly::add_job(&c, "extract", "s1", 4, "v").unwrap();
        c.execute("UPDATE job SET status = 'failed', attempts = 3", []).unwrap();
        assert_eq!(post_requeue(&c, r#"{"target": "failed"}"#).0, 200);
        let st: String = c.query_row("SELECT status FROM job", [], |r| r.get(0)).unwrap();
        assert_eq!(st, "pending");
        assert_eq!(post_requeue(&c, r#"{"target": "abc"}"#).0, 400);
        assert_eq!(post_requeue(&c, "{}").0, 400);
        let r = post_request(&c, r#"{"speech_ids": ["nope"]}"#);
        assert_eq!(r.0, 200);
        assert!(r.2.contains("\"unknown\":[\"nope\"]"));
        assert_eq!(post_request(&c, r#"{"speech_ids": []}"#).0, 400);
    }

    #[test]
    fn guards() {
        let open = || -> Result<Connection> { Ok(mem()) };
        // static + api ok
        assert_eq!(handle(&req("GET", "/", None, ""), 8787, &open).0, 200);
        assert_eq!(handle(&req("GET", "/api/status", None, ""), 8787, &open).0, 200);
        let mut r = req("GET", "/", None, "");
        r.host = Some("evil.example:8787");
        assert_eq!(handle(&r, 8787, &open).0, 403);
        r.host = None;
        assert_eq!(handle(&r, 8787, &open).0, 403);
        r.host = Some("localhost:8787");
        assert_eq!(handle(&r, 8787, &open).0, 200);
        r.host = Some("127.0.0.1:9999");
        assert_eq!(handle(&r, 8787, &open).0, 403);
        // local network: any IP address with the right port; names only if allowed
        r.host = Some("192.168.1.50:8787");
        assert_ne!(handle(&r, 8787, &open).0, 403);
        r.host = Some("[fe80::1]:8787");
        assert_ne!(handle(&r, 8787, &open).0, 403);
        r.host = Some("192.168.1.50.evil.example:8787");
        assert_eq!(handle(&r, 8787, &open).0, 403);
        r.host = Some("192.168.1.50");
        assert_eq!(handle(&r, 8787, &open).0, 403);
        // POST needs JSON content type
        assert_eq!(handle(&req("POST", "/api/config", None, r#"{"budget":1}"#), 8787, &open).0, 415);
        assert_eq!(handle(&req("POST", "/api/config", Some("text/plain"), r#"{"budget":1}"#), 8787, &open).0, 415);
        assert_eq!(handle(&req("POST", "/api/config", Some("application/json; charset=utf-8"), r#"{"budget":1}"#), 8787, &open).0, 200);
        assert_eq!(handle(&req("GET", "/nothing", None, ""), 8787, &open).0, 404);
        assert_eq!(handle(&req("DELETE", "/api/status", None, ""), 8787, &open).0, 405);
    }

    #[test]
    fn review_api_decodes_key_and_validates() {
        let c = mem();
        c.execute(
            "INSERT INTO claim_check(claim_key, model, version, verdict, sources, confidence, created_at) VALUES ('xml:ID1#0', 'claude-cli/haiku', 5, 'widerlegt', '[]', 80, 'x')",
            [],
        )
        .unwrap();
        let cfg = nightly::Config::load(&c).unwrap();
        let r = post_review(&c, &review::percent_decode("xml%3AID1%230"), r#"{"action": "correct", "verdict": "ungenau"}"#);
        assert_eq!(r.0, 400, "{}", r.2); // note missing
        let r = post_review(&c, &review::percent_decode("xml%3AID1%230"), r#"{"action": "correct", "verdict": "falsch", "note": "n"}"#);
        assert_eq!(r.0, 400);
        let r = post_review(&c, &review::percent_decode("xml%3AID1%230"), r#"{"action": "correct", "verdict": "ungenau", "note": "n"}"#);
        assert_eq!(r.0, 200, "{}", r.2);
        assert!(r.2.contains("\"claim_key\":\"xml:ID1#0\""));
        assert!(r.2.contains("\"ai_verdict\":\"widerlegt\""));
        assert_eq!(post_review(&c, "xml:nope#0", r#"{"action": "confirm"}"#).0, 404);
        assert_eq!(post_review(&c, "xml:ID1#0", "{").0, 400);
        assert_eq!(review::agreement(&c, &cfg).unwrap()["overall"]["disagree"], 1);
        assert_eq!(status_full(&c).unwrap()["review"]["overall"]["n"], 1);
    }

    #[test]
    fn review_routes_through_handle() {
        let dir = std::env::temp_dir().join(format!("btvocab-admin-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let c = Connection::open(&path).unwrap();
            c.execute_batch(crate::db::SCHEMA).unwrap();
            nightrun::ensure_tables(&c).unwrap();
            c.execute(
                "INSERT INTO claim_check(claim_key, model, version, verdict, sources, confidence, created_at) VALUES ('xml:ID1#0', 'claude-cli/haiku', 5, 'widerlegt', '[]', 80, 'x')",
                [],
            )
            .unwrap();
        }
        let open = || -> Result<Connection> { Ok(Connection::open(&path)?) };
        let cj = Some("application/json");
        let r = handle(&req("POST", "/api/review/xml%3AID1%230", cj, r#"{"action": "confirm"}"#), 8787, &open);
        assert_eq!(r.0, 200, "{}", r.2);
        assert!(r.2.contains("xml:ID1#0"));
        assert_eq!(handle(&req("POST", "/api/review/xml%3AID1%230", None, r#"{"action": "confirm"}"#), 8787, &open).0, 415);
        let r = handle(&req("GET", "/api/review?reviewed=all&sort=risk", None, ""), 8787, &open);
        assert_eq!(r.0, 200, "{}", r.2);
        let v: Value = serde_json::from_str(&r.2).unwrap();
        assert_eq!(v["total"], 0); // no speech row: not a card of the current pipeline
        assert_eq!(handle(&req("GET", "/api/review?sort=nope", None, ""), 8787, &open).0, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

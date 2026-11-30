//! Nightly fact-check runner, part 1: the job queue (docs/nightly-factcheck-spec.md §4,
//! docs/nightly-implementation-plan.md M3). Tables, `enqueue`, job lifecycle, `next_task`,
//! status and config. The runner loop itself is M4.
//!
//! Queue model: one job per speech (extract, faith) or per claim (check). Priorities: 1 new
//! speeches, 2 manual requests, 3 the sample walk, 4 the extraction backlog. Results live in the
//! existing tables (`claim_pilot`, `claim_faith`, `claim_check`); the queue only orchestrates.

// Lifecycle helpers (next_task, complete, ...) are only used by the M4 runner and the tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::claims::{JobUsage, Pipeline};

/// Wahlperioden the nightly backlog covers.
pub const BACKLOG_WPS: &[i64] = &[18, 19, 20, 21];
/// A speech counts as "new" for P1 for this many days.
const NEW_DAYS: i64 = 14;
/// Per party and ISO week, this many of the newest speeches become check targets.
const NEW_PER_PARTY_WEEK: usize = 3;
pub const MAX_ATTEMPTS: i64 = 3;

const DDL: &str = "
CREATE TABLE IF NOT EXISTS job (
  id INTEGER PRIMARY KEY,
  stage TEXT NOT NULL,            -- extract | faith | check
  item TEXT NOT NULL,             -- speech id (extract, faith) or claim key (check)
  priority INTEGER NOT NULL,      -- 1..4
  version TEXT NOT NULL,          -- pipeline tag, see Config::v_*
  status TEXT NOT NULL,           -- pending | running | done | failed | skipped
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  run_id INTEGER,                 -- night_run.id that ran it
  updated_at TEXT NOT NULL,
  cost_equiv REAL, seconds REAL, input_tokens INTEGER, output_tokens INTEGER,
  model_ids TEXT, created_at TEXT,
  UNIQUE (stage, item, version));
CREATE INDEX IF NOT EXISTS job_queue ON job(status, stage, priority);
CREATE INDEX IF NOT EXISTS job_run ON job(run_id);
CREATE TABLE IF NOT EXISTS night_run (
  id INTEGER PRIMARY KEY, started_at TEXT, ended_at TEXT,
  stop_reason TEXT,               -- window_end | budget | limit | weekly_cap | user_active | error | done
  calls INTEGER, cost_equiv REAL, input_tokens INTEGER, output_tokens INTEGER,
  done_extract INTEGER, done_faith INTEGER, done_check INTEGER, failed INTEGER,
  limit_message TEXT);
CREATE TABLE IF NOT EXISTS night_config (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  until_hhmm TEXT NOT NULL DEFAULT '10:00',
  budget REAL NOT NULL DEFAULT 10,
  weekly_cap REAL NOT NULL DEFAULT 60,
  weekly_ceiling REAL NOT NULL DEFAULT 150,
  check_share REAL NOT NULL DEFAULT 0.5,
  pause_when_active INTEGER NOT NULL DEFAULT 1,
  jobs TEXT NOT NULL DEFAULT '1',
  frozen INTEGER NOT NULL DEFAULT 0,
  extract_model TEXT NOT NULL DEFAULT 'haiku',
  batch INTEGER NOT NULL DEFAULT 5,
  prompt_version INTEGER NOT NULL DEFAULT 1,
  faith_model TEXT NOT NULL DEFAULT 'haiku',
  check_model TEXT NOT NULL DEFAULT 'haiku',
  check_version INTEGER NOT NULL DEFAULT 5,
  sample_seed INTEGER NOT NULL DEFAULT 1,
  sample_per_stratum INTEGER NOT NULL DEFAULT 150);
INSERT OR IGNORE INTO night_config(id) VALUES (1);
CREATE TABLE IF NOT EXISTS night_config_log (at TEXT, field TEXT, old TEXT, new TEXT, reason TEXT);
CREATE TABLE IF NOT EXISTS check_target (
  speech_id TEXT NOT NULL, source TEXT NOT NULL,   -- new | manual | sample
  priority INTEGER NOT NULL, PRIMARY KEY (speech_id, source)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sample_claim (
  claim_key TEXT PRIMARY KEY, stratum TEXT NOT NULL, rank INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS night_request (speech_id TEXT PRIMARY KEY, requested_at TEXT) WITHOUT ROWID;
";

/// Create the queue tables (and the tables they read from). Safe to call repeatedly.
pub fn ensure_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(crate::claims::SCHEMA)?;
    conn.execute_batch(crate::claims::FAITH_TABLE)?;
    conn.execute_batch(crate::claims::CHECK_TABLE)?;
    conn.execute_batch(DDL)?;
    // M9 columns (older databases): check reuse on/off and its confidence gate.
    let _ = conn.execute("ALTER TABLE night_config ADD COLUMN reuse_checks INTEGER NOT NULL DEFAULT 1", []);
    let _ = conn.execute("ALTER TABLE night_config ADD COLUMN reuse_gate INTEGER NOT NULL DEFAULT 60", []);
    // Window start (the timer polls every 5 min and starts the runner once the window is open).
    let _ = conn.execute("ALTER TABLE night_config ADD COLUMN start_hhmm TEXT NOT NULL DEFAULT '01:00'", []);
    let _ = conn.execute("ALTER TABLE claim_check ADD COLUMN reused_from TEXT", []);
    conn.execute_batch(crate::review::REVIEW_TABLE)?;
    crate::reuse::ensure_tables(conn)?;
    Ok(())
}

// --- Config ---------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub until_hhmm: String,
    pub budget: f64,
    pub weekly_cap: f64,
    pub weekly_ceiling: f64,
    pub check_share: f64,
    pub pause_when_active: bool,
    pub jobs: String,
    pub frozen: bool,
    pub extract_model: String,
    pub batch: i64,
    pub prompt_version: i64,
    pub faith_model: String,
    pub check_model: String,
    pub check_version: i64,
    pub sample_seed: i64,
    pub sample_per_stratum: i64,
    pub reuse_checks: bool,
    pub reuse_gate: i64,
    /// Window start HH:MM (German time, like `until_hhmm`).
    pub start_hhmm: String,
}

#[derive(Clone, Copy)]
enum Kind {
    Text,
    Real,
    Int,
}

/// Every settable column with its type (whitelist for `set`).
const FIELDS: &[(&str, Kind)] = &[
    ("until_hhmm", Kind::Text), ("budget", Kind::Real), ("weekly_cap", Kind::Real), ("weekly_ceiling", Kind::Real),
    ("check_share", Kind::Real), ("pause_when_active", Kind::Int), ("jobs", Kind::Text), ("frozen", Kind::Int),
    ("extract_model", Kind::Text), ("batch", Kind::Int), ("prompt_version", Kind::Int), ("faith_model", Kind::Text),
    ("check_model", Kind::Text), ("check_version", Kind::Int), ("sample_seed", Kind::Int), ("sample_per_stratum", Kind::Int),
    ("reuse_checks", Kind::Int), ("reuse_gate", Kind::Int), ("start_hhmm", Kind::Text),
];

impl Config {
    pub fn load(conn: &Connection) -> Result<Config> {
        ensure_tables(conn)?;
        Ok(conn.query_row(
            "SELECT until_hhmm, budget, weekly_cap, weekly_ceiling, check_share, pause_when_active, jobs, frozen,
                    extract_model, batch, prompt_version, faith_model, check_model, check_version, sample_seed, sample_per_stratum,
                    reuse_checks, reuse_gate, start_hhmm
             FROM night_config WHERE id = 1",
            [],
            |r| {
                Ok(Config {
                    until_hhmm: r.get(0)?, budget: r.get(1)?, weekly_cap: r.get(2)?, weekly_ceiling: r.get(3)?,
                    check_share: r.get(4)?, pause_when_active: r.get::<_, i64>(5)? != 0, jobs: r.get(6)?,
                    frozen: r.get::<_, i64>(7)? != 0, extract_model: r.get(8)?, batch: r.get(9)?, prompt_version: r.get(10)?,
                    faith_model: r.get(11)?, check_model: r.get(12)?, check_version: r.get(13)?, sample_seed: r.get(14)?,
                    sample_per_stratum: r.get(15)?, reuse_checks: r.get::<_, i64>(16)? != 0, reuse_gate: r.get(17)?,
                    start_hhmm: r.get(18)?,
                })
            },
        )?)
    }

    pub fn pipeline(&self) -> Pipeline {
        Pipeline {
            extract_model: self.extract_model.clone(),
            batch: self.batch.max(1) as usize,
            prompt_version: self.prompt_version,
            faith_model: self.faith_model.clone(),
            check_model: self.check_model.clone(),
            check_version: self.check_version,
            reuse_gate: self.reuse_checks.then_some(self.reuse_gate),
        }
    }

    /// `job.version` of extraction jobs.
    pub fn v_extract(&self) -> String {
        format!("x{}-{}-b{}", self.prompt_version, self.extract_model, self.batch)
    }
    /// `job.version` of faithfulness jobs (the x part: claim keys depend on the extraction).
    pub fn v_faith(&self) -> String {
        format!("f-{}-x{}", self.faith_model, self.prompt_version)
    }
    /// `job.version` of check jobs.
    pub fn v_check(&self) -> String {
        format!("c{}-{}-x{}", self.check_version, self.check_model, self.prompt_version)
    }

    pub(crate) fn faith_model_name(&self) -> String {
        format!("claude-cli/{}", self.faith_model)
    }
    pub(crate) fn check_model_name(&self) -> String {
        format!("claude-cli/{}", self.check_model)
    }
}

/// Change one config column (validated) and log it in `night_config_log`. Returns whether the
/// value actually changed.
pub fn set(conn: &Connection, field: &str, value: &str, reason: &str) -> Result<bool> {
    let kind = FIELDS.iter().find(|(f, _)| *f == field).map(|(_, k)| *k).with_context(|| format!("unknown config field {field}"))?;
    let v: rusqlite::types::Value = match kind {
        Kind::Text => rusqlite::types::Value::Text(value.to_string()),
        Kind::Real => rusqlite::types::Value::Real(value.parse().with_context(|| format!("{field}: not a number: {value}"))?),
        Kind::Int => rusqlite::types::Value::Integer(value.parse().with_context(|| format!("{field}: not an integer: {value}"))?),
    };
    match field {
        "until_hhmm" | "start_hhmm" => {
            let ok = value.split_once(':').is_some_and(|(h, m)| {
                h.len() == 2 && m.len() == 2 && h.parse::<u32>().is_ok_and(|h| h < 24) && m.parse::<u32>().is_ok_and(|m| m < 60)
            });
            if !ok {
                bail!("{} must be HH:MM", if field == "until_hhmm" { "until" } else { "start" });
            }
        }
        "jobs" if !["1", "2", "auto"].contains(&value) => bail!("jobs must be 1, 2 or auto"),
        "check_share" if !(0.0..=1.0).contains(&value.parse::<f64>().unwrap_or(-1.0)) => bail!("check_share must be between 0 and 1"),
        "pause_when_active" | "frozen" | "reuse_checks" if !["0", "1"].contains(&value) => bail!("{field} must be 0 or 1"),
        "budget" | "weekly_cap" | "weekly_ceiling" if value.parse::<f64>().unwrap_or(-1.0) < 0.0 => bail!("{field} must be >= 0"),
        "sample_per_stratum" if value.parse::<i64>().unwrap_or(-1) < 0 => bail!("sample_per_stratum must be >= 0"),
        "reuse_gate" if !(0..=100).contains(&value.parse::<i64>().unwrap_or(-1)) => bail!("reuse_gate must be 0..100"),
        "batch" | "prompt_version" | "check_version" if value.parse::<i64>().unwrap_or(0) < 1 => bail!("{field} must be >= 1"),
        _ => {}
    }
    ensure_tables(conn)?;
    let old: String = conn.query_row(&format!("SELECT CAST({field} AS TEXT) FROM night_config WHERE id = 1"), [], |r| r.get(0))?;
    conn.execute(&format!("UPDATE night_config SET {field} = ?1 WHERE id = 1"), [&v])?;
    let new: String = conn.query_row(&format!("SELECT CAST({field} AS TEXT) FROM night_config WHERE id = 1"), [], |r| r.get(0))?;
    if old == new {
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO night_config_log(at, field, old, new, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![crate::fetch::now_iso(), field, old, new, reason],
    )?;
    Ok(true)
}

// --- FNV ------------------------------------------------------------------------------------

/// FNV-1a 64-bit over raw bytes (not `DefaultHasher`, whose output may change between releases).
fn fnv1a64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for p in parts {
        for &b in *p {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

/// Sample rank of a claim: FNV-1a-64 over the decimal seed text followed by the claim key.
pub fn claim_rank(seed: i64, claim_key: &str) -> u64 {
    fnv1a64(&[seed.to_string().as_bytes(), claim_key.as_bytes()])
}

// --- Enqueue --------------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct EnqueueStats {
    pub eligible: usize,
    pub extracted: usize,
    pub new_extract: i64,
    pub new_faith: i64,
    pub new_check: i64,
    pub targets: i64,
    pub sample_claims: i64,
    pub sample_pending_faith: i64,
}

impl std::fmt::Display for EnqueueStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "eligible speeches {} ({} extracted); new jobs: extract {}, faith {}, check {}; check targets {}; sample {} claims ({} awaiting faith)",
            self.eligible, self.extracted, self.new_extract, self.new_faith, self.new_check, self.targets, self.sample_claims,
            self.sample_pending_faith
        )
    }
}

pub(crate) struct Elig {
    pub(crate) id: String,
    pub(crate) wp: i64,
    pub(crate) party: String,
    pub(crate) date: String,
    pub(crate) week: String,
}

/// Same filter as `claims::latest()` (population, MPs, not fraktionslos, 300–2500 words, parties
/// with ≥ 100 speeches in that WP), for the backlog WPs.
pub(crate) fn eligible(conn: &Connection) -> Result<Vec<Elig>> {
    let wps = BACKLOG_WPS.iter().map(|w| w.to_string()).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT s.id, s.wahlperiode, s.party, s.date, strftime('%G-%V', s.date)
         FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {} AND s.role_kind IS NULL AND s.wahlperiode IN ({wps}) AND s.party <> 'fraktionslos'
           AND m.n_tokens BETWEEN 300 AND 2500
           AND (s.wahlperiode, s.party) IN
               (SELECT wahlperiode, party FROM speech WHERE wahlperiode IN ({wps}) GROUP BY wahlperiode, party HAVING COUNT(*) >= 100)
         ORDER BY s.date DESC, s.id DESC",
        crate::claims::population()
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st
        .query_map([], |r| Ok(Elig { id: r.get(0)?, wp: r.get(1)?, party: r.get(2)?, date: r.get(3)?, week: r.get::<_, Option<String>>(4)?.unwrap_or_default() }))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Speeches with an extraction of the configured pipeline, with their claim count.
pub(crate) fn extracted(conn: &Connection, cfg: &Config) -> Result<HashMap<String, i64>> {
    let p = cfg.pipeline();
    let mut st = conn.prepare(
        "SELECT speech_id, COALESCE(json_array_length(reply, '$.claims'), 0) FROM claim_pilot
         WHERE model = ?1 AND reasoning = ?2 AND prompt_version = ?3",
    )?;
    let rows = st
        .query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Insert a pending job, or promote an existing pending one to a better (lower) priority. Never
/// demotes, never duplicates, never touches running / done / failed jobs.
pub fn add_job(conn: &Connection, stage: &str, item: &str, priority: i64, version: &str) -> Result<()> {
    let now = crate::fetch::now_iso();
    conn.prepare_cached(
        "INSERT INTO job(stage, item, priority, version, status, attempts, updated_at, created_at)
         VALUES (?1, ?2, ?3, ?4, 'pending', 0, ?5, ?5)
         ON CONFLICT(stage, item, version) DO UPDATE SET priority = MIN(priority, excluded.priority), updated_at = excluded.updated_at
         WHERE status = 'pending' AND excluded.priority < priority",
    )?
    .execute(params![stage, item, priority, version, now])?;
    Ok(())
}

fn add_target(conn: &Connection, speech_id: &str, source: &str, priority: i64) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO check_target(speech_id, source, priority) VALUES (?1, ?2, ?3)
         ON CONFLICT(speech_id, source) DO UPDATE SET priority = MIN(priority, excluded.priority)",
    )?
    .execute(params![speech_id, source, priority])?;
    Ok(())
}

fn job_count(conn: &Connection, stage: &str) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM job WHERE stage = ?1", [stage], |r| r.get(0))?)
}

/// (Re)build the queue from the DB state. Idempotent: rerunning adds nothing new unless the data
/// changed (new speeches, finished faith checks that free sample slots, new requests).
pub fn enqueue(conn: &Connection, cfg: &Config, today: &str) -> Result<EnqueueStats> {
    ensure_tables(conn)?;
    let before = (job_count(conn, "extract")?, job_count(conn, "faith")?, job_count(conn, "check")?);
    let tx = conn.unchecked_transaction()?;
    let elig = eligible(conn)?;
    let ext = extracted(conn, cfg)?;
    let vx = cfg.v_extract();
    let mut stats = EnqueueStats { eligible: elig.len(), extracted: elig.iter().filter(|e| ext.contains_key(&e.id)).count(), ..Default::default() };

    // P1: new speeches -> extraction; newest 3 per party and ISO week become 'new' check targets.
    let cutoff: String = conn.query_row("SELECT date(?1, ?2)", params![today, format!("-{NEW_DAYS} days")], |r| r.get(0))?;
    let mut per_week: HashMap<(&str, &str), usize> = HashMap::new();
    for e in elig.iter().filter(|e| e.date.as_str() >= cutoff.as_str()) {
        if !ext.contains_key(&e.id) {
            add_job(conn, "extract", &e.id, 1, &vx)?;
        }
        let n = per_week.entry((e.party.as_str(), e.week.as_str())).or_default();
        if *n < NEW_PER_PARTY_WEEK {
            *n += 1;
            add_target(conn, &e.id, "new", 1)?;
        }
    }

    // P2: manual requests.
    let reqs: Vec<String> = conn
        .prepare(
            "SELECT r.speech_id FROM night_request r JOIN speech s ON s.id = r.speech_id JOIN metrics m ON m.speech_id = s.id ORDER BY r.requested_at",
        )?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in &reqs {
        add_target(conn, id, "manual", 2)?;
        if !ext.contains_key(id) {
            add_job(conn, "extract", id, 2, &vx)?;
        }
    }

    // P3: sample walk (faith + checks, created downstream).
    sample_walk(conn, cfg, &elig, &ext, &mut stats)?;

    // P4: the rest of the backlog.
    for e in elig.iter().filter(|e| !ext.contains_key(&e.id)) {
        add_job(conn, "extract", &e.id, 4, &vx)?;
    }

    // Converge: faith / check jobs for everything already extracted or judged.
    downstream_all(conn, cfg)?;
    tx.commit()?;

    stats.new_extract = job_count(conn, "extract")? - before.0;
    stats.new_faith = job_count(conn, "faith")? - before.1;
    stats.new_check = job_count(conn, "check")? - before.2;
    stats.targets = conn.query_row("SELECT COUNT(*) FROM check_target", [], |r| r.get(0))?;
    Ok(stats)
}

/// Faith verdicts of the configured pipeline: claim key -> (asserted, faithful).
fn faith_map(conn: &Connection, cfg: &Config) -> Result<HashMap<String, (bool, String)>> {
    let p = cfg.pipeline();
    let mut st = conn.prepare(
        "SELECT claim_key, asserted, faithful FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4",
    )?;
    let rows = st
        .query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version, cfg.faith_model_name()], |r| {
            Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)? != 0, r.get::<_, String>(2)?)))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// The sample walk (plan §0 gap 4). Per stratum (party × WP), rank extracted claims by
/// `claim_rank` and walk upwards until `sample_per_stratum` claims are faithful or awaiting a
/// faith verdict. `sample_claim` is rebuilt from scratch each time.
fn sample_walk(conn: &Connection, cfg: &Config, elig: &[Elig], ext: &HashMap<String, i64>, stats: &mut EnqueueStats) -> Result<()> {
    let faith = faith_map(conn, cfg)?;
    let faith_status: HashMap<String, String> = {
        let mut st = conn.prepare("SELECT item, status FROM job WHERE stage = 'faith' AND version = ?1")?;
        st.query_map([cfg.v_faith()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let mut strata: BTreeMap<(String, i64), Vec<(u64, String, &str)>> = BTreeMap::new();
    for e in elig {
        let Some(&n) = ext.get(&e.id) else { continue };
        let v = strata.entry((e.party.clone(), e.wp)).or_default();
        for k in 0..n {
            let key = format!("{}#{k}", e.id);
            v.push((claim_rank(cfg.sample_seed, &key), key, e.id.as_str()));
        }
    }
    conn.execute("DELETE FROM sample_claim", [])?;
    let want = cfg.sample_per_stratum.max(0) as usize;
    for ((party, wp), mut claims) in strata {
        claims.sort();
        let stratum = format!("{party}|{wp}");
        let (mut passed, mut pending) = (0usize, 0usize);
        for (rank, key, speech) in claims {
            if passed + pending >= want {
                break;
            }
            match faith.get(&key) {
                Some((true, f)) if f == "ja" => {
                    passed += 1;
                    conn.execute("INSERT INTO sample_claim VALUES (?1, ?2, ?3)", params![key, stratum, rank as i64])?;
                    add_target(conn, speech, "sample", 3)?;
                    add_job(conn, "check", &key, 3, &cfg.v_check())?;
                }
                Some(_) => {}
                // A finished (or given-up) faith job that left this claim without a verdict
                // must not block the stratum forever.
                None if matches!(faith_status.get(speech).map(String::as_str), Some("done" | "failed")) => {}
                None => {
                    pending += 1;
                    stats.sample_pending_faith += 1;
                    conn.execute("INSERT INTO sample_claim VALUES (?1, ?2, ?3)", params![key, stratum, rank as i64])?;
                    add_target(conn, speech, "sample", 3)?;
                    add_job(conn, "faith", speech, 3, &cfg.v_faith())?;
                }
            }
        }
    }
    stats.sample_claims = conn.query_row("SELECT COUNT(*) FROM sample_claim", [], |r| r.get(0))?;
    Ok(())
}

// --- Downstream jobs ------------------------------------------------------------------------

/// Faith / check jobs for one speech, if it is a check target and extracted:
/// - a faith job (best target priority) while some claim has no verdict yet;
/// - a check job per claim with asserted && faithful = ja: all of them for 'new' / 'manual'
///   targets, only the `sample_claim` ones for 'sample' targets. Claims that already have a
///   check result for the configured model and version get no job.
fn downstream_speech(conn: &Connection, cfg: &Config, speech_id: &str) -> Result<()> {
    let targets: Vec<(String, i64)> = conn
        .prepare("SELECT source, priority FROM check_target WHERE speech_id = ?1")?
        .query_map([speech_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if targets.is_empty() {
        return Ok(());
    }
    let p = cfg.pipeline();
    let n: Option<i64> = conn
        .query_row(
            "SELECT COALESCE(json_array_length(reply, '$.claims'), 0) FROM claim_pilot
             WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
            params![speech_id, p.ref_model(), p.ref_variant(), p.prompt_version],
            |r| r.get(0),
        )
        .optional()?;
    let Some(n) = n.filter(|n| *n > 0) else { return Ok(()) };
    let best = targets.iter().map(|t| t.1).min().unwrap_or(4);
    let verdicts: HashMap<String, (bool, String)> = {
        let mut st = conn.prepare(
            "SELECT claim_key, asserted, faithful FROM claim_faith
             WHERE claim_key >= ?1 || '#' AND claim_key < ?1 || '$'
               AND ref_model = ?2 AND ref_variant = ?3 AND prompt_version = ?4 AND model = ?5",
        )?;
        st.query_map(params![speech_id, p.ref_model(), p.ref_variant(), p.prompt_version, cfg.faith_model_name()], |r| {
            Ok((r.get::<_, String>(0)?, (r.get::<_, i64>(1)? != 0, r.get::<_, String>(2)?)))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    if (verdicts.len() as i64) < n {
        add_job(conn, "faith", speech_id, best, &cfg.v_faith())?;
    }
    let vc = cfg.v_check();
    for k in 0..n {
        let key = format!("{speech_id}#{k}");
        if !matches!(verdicts.get(&key), Some((true, f)) if f == "ja") {
            continue;
        }
        let in_sample = || -> Result<bool> { Ok(conn.query_row("SELECT COUNT(*) > 0 FROM sample_claim WHERE claim_key = ?1", [&key], |r| r.get(0))?) };
        let mut prio = None::<i64>;
        for (source, tp) in &targets {
            if (source != "sample" || in_sample()?) && prio.is_none_or(|p| *tp < p) {
                prio = Some(*tp);
            }
        }
        let Some(prio) = prio else { continue };
        let checked: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
            params![key, cfg.check_model_name(), cfg.check_version],
            |r| r.get(0),
        )?;
        if !checked {
            add_job(conn, "check", &key, prio, &vc)?;
        }
    }
    Ok(())
}

fn downstream_all(conn: &Connection, cfg: &Config) -> Result<()> {
    let ids: Vec<String> = conn
        .prepare("SELECT DISTINCT speech_id FROM check_target")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        downstream_speech(conn, cfg, &id)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: i64,
    pub stage: String,
    pub item: String,
    pub priority: i64,
}

impl Job {
    pub fn load(conn: &Connection, id: i64) -> Result<Job> {
        Ok(conn.query_row("SELECT id, stage, item, priority FROM job WHERE id = ?1", [id], |r| {
            Ok(Job { id: r.get(0)?, stage: r.get(1)?, item: r.get(2)?, priority: r.get(3)? })
        })?)
    }
}

/// Called after a job finished (by `complete`, or by the runner): creates the downstream jobs
/// that the finished work unlocks. Check jobs unlock nothing.
pub fn on_done(conn: &Connection, cfg: &Config, job: &Job) -> Result<()> {
    match job.stage.as_str() {
        "extract" | "faith" => downstream_speech(conn, cfg, &job.item),
        _ => Ok(()),
    }
}

// --- Job lifecycle --------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    Extract { job_ids: Vec<i64>, speech_ids: Vec<String> },
    Faith { job_id: i64, speech_id: String },
    Check { job_id: i64, speech_id: String, claim_key: String },
}

/// This night's cost by side: extraction vs. faith + check.
#[derive(Debug, Default, Clone, Copy)]
pub struct Spend {
    pub extract: f64,
    pub check: f64,
}

impl Spend {
    pub fn of_run(conn: &Connection, run_id: i64) -> Result<Spend> {
        let mut s = Spend::default();
        let mut st = conn.prepare("SELECT stage, COALESCE(SUM(cost_equiv), 0) FROM job WHERE run_id = ?1 GROUP BY stage")?;
        for row in st.query_map([run_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))? {
            let (stage, c) = row?;
            if stage == "extract" {
                s.extract += c;
            } else {
                s.check += c;
            }
        }
        Ok(s)
    }
}

fn version_of(cfg: &Config, stage: &str) -> String {
    match stage {
        "extract" => cfg.v_extract(),
        "faith" => cfg.v_faith(),
        _ => cfg.v_check(),
    }
}

/// Best pending (priority, stage) among `stages` (in tie-break order) within a priority range.
fn peek(conn: &Connection, cfg: &Config, stages: &[&'static str], lo: i64, hi: i64) -> Result<Option<(i64, &'static str)>> {
    let mut best: Option<(i64, &'static str)> = None;
    for &stage in stages {
        let p: Option<i64> = conn.query_row(
            "SELECT MIN(priority) FROM job WHERE status = 'pending' AND stage = ?1 AND version = ?2 AND priority BETWEEN ?3 AND ?4",
            params![stage, version_of(cfg, stage), lo, hi],
            |r| r.get(0),
        )?;
        if let Some(p) = p {
            if best.is_none_or(|(bp, _)| p < bp) {
                best = Some((p, stage));
            }
        }
    }
    Ok(best)
}

fn task_for(conn: &Connection, cfg: &Config, prio: i64, stage: &str) -> Result<Task> {
    let version = version_of(cfg, stage);
    if stage == "extract" {
        let rows: Vec<(i64, String)> = conn
            .prepare(
                "SELECT j.id, j.item FROM job j JOIN speech s ON s.id = j.item
                 WHERE j.stage = 'extract' AND j.status = 'pending' AND j.version = ?1 AND j.priority = ?2
                 ORDER BY s.date DESC, j.id LIMIT ?3",
            )?
            .query_map(params![version, prio, cfg.batch.max(1)], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            // pending jobs whose speech no longer exists: nothing runnable at this priority
            bail!("pending extract jobs without a speech row (priority {prio})");
        }
        return Ok(Task::Extract { job_ids: rows.iter().map(|r| r.0).collect(), speech_ids: rows.into_iter().map(|r| r.1).collect() });
    }
    let (id, item): (i64, String) = conn.query_row(
        "SELECT id, item FROM job WHERE stage = ?1 AND status = 'pending' AND version = ?2 AND priority = ?3 ORDER BY id LIMIT 1",
        params![stage, version, prio],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(if stage == "faith" {
        Task::Faith { job_id: id, speech_id: item }
    } else {
        let speech_id = item.rsplit_once('#').map_or(item.clone(), |(s, _)| s.to_string());
        Task::Check { job_id: id, speech_id, claim_key: item }
    })
}

/// The next task of the current pipeline version, or None. Does not mark anything running.
/// Order: P1/P2 first (by priority, then extract, faith, check); then P3 faith+check against P4
/// extraction by `check_share` of the night budget (the side that has used less of its share
/// goes next; a side without pending work yields to the other).
pub fn next_task(conn: &Connection, cfg: &Config, spend: &Spend) -> Result<Option<Task>> {
    if let Some((p, stage)) = peek(conn, cfg, &["extract", "faith", "check"], 1, 2)? {
        return Ok(Some(task_for(conn, cfg, p, stage)?));
    }
    let check_side = peek(conn, cfg, &["faith", "check"], 3, 99)?;
    let extract_side = peek(conn, cfg, &["extract"], 3, 99)?;
    let pick = match (check_side, extract_side) {
        (None, None) => return Ok(None),
        (Some(c), None) => c,
        (None, Some(e)) => e,
        (Some(c), Some(e)) => {
            let ratio = |spent: f64, target: f64| if target > 0.0 { spent / target } else { f64::INFINITY };
            if ratio(spend.check, cfg.check_share * cfg.budget) <= ratio(spend.extract, (1.0 - cfg.check_share) * cfg.budget) { c } else { e }
        }
    };
    Ok(Some(task_for(conn, cfg, pick.0, pick.1)?))
}

pub fn mark_running(conn: &Connection, ids: &[i64], run_id: i64) -> Result<()> {
    let now = crate::fetch::now_iso();
    for id in ids {
        conn.execute("UPDATE job SET status = 'running', run_id = ?2, updated_at = ?3 WHERE id = ?1", params![id, run_id, now])?;
    }
    Ok(())
}

/// Mark jobs done, splitting the usage evenly, then create the downstream jobs.
pub fn complete(conn: &Connection, cfg: &Config, ids: &[i64], usage: &JobUsage, run_id: i64) -> Result<()> {
    let n = ids.len().max(1) as f64;
    let now = crate::fetch::now_iso();
    for id in ids {
        conn.execute(
            "UPDATE job SET status = 'done', error = NULL, run_id = ?2, updated_at = ?3, cost_equiv = ?4, seconds = ?5,
                            input_tokens = ?6, output_tokens = ?7, model_ids = ?8 WHERE id = ?1",
            params![
                id, run_id, now, usage.cost_equiv / n, usage.seconds / n, (usage.input_tokens as f64 / n).round() as i64,
                (usage.output_tokens as f64 / n).round() as i64, usage.model_ids
            ],
        )?;
        on_done(conn, cfg, &Job::load(conn, *id)?)?;
    }
    Ok(())
}

/// One failed attempt: back to pending, or `failed` after `MAX_ATTEMPTS`.
pub fn fail(conn: &Connection, id: i64, err: &str, run_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE job SET attempts = attempts + 1, error = ?2, run_id = ?3, updated_at = ?4,
                        status = CASE WHEN attempts + 1 >= ?5 THEN 'failed' ELSE 'pending' END WHERE id = ?1",
        params![id, err, run_id, crate::fetch::now_iso(), MAX_ATTEMPTS],
    )?;
    Ok(())
}

/// Back to pending without counting an attempt (usage-limit hit, shutdown).
pub fn release(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("UPDATE job SET status = 'pending', updated_at = ?2 WHERE id = ?1 AND status = 'running'", params![id, crate::fetch::now_iso()])?;
    Ok(())
}

/// Crash recovery: `running` jobs of a dead runner go back to pending. Returns how many.
pub fn reset_stale(conn: &Connection) -> Result<usize> {
    Ok(conn.execute("UPDATE job SET status = 'pending', updated_at = ?1 WHERE status = 'running'", [crate::fetch::now_iso()])?)
}

/// `night requeue`: one job, or all `failed` ones, back to pending with attempts 0. Returns the count.
pub fn requeue(conn: &Connection, target: &str) -> Result<usize> {
    ensure_tables(conn)?;
    let now = crate::fetch::now_iso();
    Ok(if target == "failed" {
        conn.execute("UPDATE job SET status = 'pending', attempts = 0, error = NULL, updated_at = ?1 WHERE status = 'failed'", [now])?
    } else {
        let id: i64 = target.parse().context("requeue takes a job id or 'failed'")?;
        conn.execute("UPDATE job SET status = 'pending', attempts = 0, error = NULL, updated_at = ?2 WHERE id = ?1", params![id, now])?
    })
}

/// `claims enqueue --speech`: record manual requests.
pub fn request_speeches(conn: &Connection, ids: &[String]) -> Result<usize> {
    ensure_tables(conn)?;
    let mut n = 0;
    for id in ids {
        let known: bool = conn.query_row("SELECT COUNT(*) > 0 FROM speech WHERE id = ?1", [id], |r| r.get(0))?;
        if !known {
            eprintln!("warning: unknown speech id {id}, ignored");
            continue;
        }
        n += conn.execute("INSERT OR IGNORE INTO night_request(speech_id, requested_at) VALUES (?1, ?2)", params![id, crate::fetch::now_iso()])?;
    }
    Ok(n)
}

// --- Status ---------------------------------------------------------------------------------

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let m = v.len() / 2;
    Some(if v.len() % 2 == 1 { v[m] } else { (v[m - 1] + v[m]) / 2.0 })
}

pub fn status(conn: &Connection) -> Result<Value> {
    let cfg = Config::load(conn)?;
    // Only jobs of the current pipeline versions: after a version switch (e.g. extraction prompt
    // 1 → 3) the old jobs stay in the table but are never picked (see `peek`); they are reported
    // separately as `stale` instead of inflating the queue and the ETA.
    let vs = [cfg.v_extract(), cfg.v_faith(), cfg.v_check()];
    const CURRENT: &str = "((stage = 'extract' AND version = ?1) OR (stage = 'faith' AND version = ?2) OR (stage = 'check' AND version = ?3))";
    let counts: Vec<Value> = conn
        .prepare(&format!("SELECT stage, status, priority, COUNT(*) FROM job WHERE {CURRENT} GROUP BY stage, status, priority ORDER BY stage, status, priority"))?
        .query_map(params![vs[0], vs[1], vs[2]], |r| Ok(json!({"stage": r.get::<_, String>(0)?, "status": r.get::<_, String>(1)?, "priority": r.get::<_, i64>(2)?, "n": r.get::<_, i64>(3)?})))?
        .collect::<rusqlite::Result<_>>()?;
    let nights: Vec<Value> = conn
        .prepare(
            "SELECT id, started_at, ended_at, stop_reason, calls, cost_equiv, input_tokens, output_tokens, done_extract, done_faith, done_check, failed, limit_message
             FROM night_run ORDER BY id DESC LIMIT 14",
        )?
        .query_map([], |r| {
            Ok(json!({"id": r.get::<_, i64>(0)?, "started_at": r.get::<_, Option<String>>(1)?, "ended_at": r.get::<_, Option<String>>(2)?,
                "stop_reason": r.get::<_, Option<String>>(3)?, "calls": r.get::<_, Option<i64>>(4)?, "cost_equiv": r.get::<_, Option<f64>>(5)?,
                "input_tokens": r.get::<_, Option<i64>>(6)?, "output_tokens": r.get::<_, Option<i64>>(7)?,
                "done_extract": r.get::<_, Option<i64>>(8)?, "done_faith": r.get::<_, Option<i64>>(9)?, "done_check": r.get::<_, Option<i64>>(10)?,
                "failed": r.get::<_, Option<i64>>(11)?, "limit_message": r.get::<_, Option<String>>(12)?}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let failed: Vec<Value> = conn
        .prepare("SELECT id, stage, item, error FROM job WHERE status = 'failed' ORDER BY id")?
        .query_map([], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "stage": r.get::<_, String>(1)?, "item": r.get::<_, String>(2)?, "error": r.get::<_, Option<String>>(3)?})))?
        .collect::<rusqlite::Result<_>>()?;
    let p = cfg.pipeline();
    let sample: Vec<Value> = conn
        .prepare(
            "SELECT sc.stratum, COUNT(*), COUNT(f.claim_key)
             FROM sample_claim sc LEFT JOIN claim_faith f ON f.claim_key = sc.claim_key AND f.asserted = 1 AND f.faithful = 'ja'
               AND f.ref_model = ?1 AND f.ref_variant = ?2 AND f.prompt_version = ?3 AND f.model = ?4
             GROUP BY sc.stratum ORDER BY sc.stratum",
        )?
        .query_map(params![p.ref_model(), p.ref_variant(), p.prompt_version, cfg.faith_model_name()], |r| {
            Ok(json!({"stratum": r.get::<_, String>(0)?, "sampled": r.get::<_, i64>(1)?, "passed": r.get::<_, i64>(2)?, "target": cfg.sample_per_stratum}))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // ETA: remaining pending ÷ median jobs done per night over the last 7 nights.
    let last7: Vec<(i64, i64, i64)> = conn
        .prepare("SELECT COALESCE(done_extract, 0), COALESCE(done_faith, 0), COALESCE(done_check, 0) FROM night_run ORDER BY id DESC LIMIT 7")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut eta = serde_json::Map::new();
    for (i, stage) in ["extract", "faith", "check"].into_iter().enumerate() {
        let remaining: i64 = conn.query_row(
            "SELECT COUNT(*) FROM job WHERE stage = ?1 AND version = ?2 AND status IN ('pending', 'running')",
            params![stage, version_of(&cfg, stage)],
            |r| r.get(0),
        )?;
        let mut per: Vec<f64> = last7.iter().map(|t| [t.0, t.1, t.2][i] as f64).collect();
        let med = median(&mut per);
        let nights = match med {
            Some(m) if m > 0.0 => json!(remaining as f64 / m),
            _ => Value::Null,
        };
        eta.insert(stage.into(), json!({"remaining": remaining, "median_per_night": med, "nights": nights}));
    }
    let stale: Vec<Value> = conn
        .prepare(&format!("SELECT version, COUNT(*) FROM job WHERE status = 'pending' AND NOT {CURRENT} GROUP BY version ORDER BY version"))?
        .query_map(params![vs[0], vs[1], vs[2]], |r| Ok(json!({"version": r.get::<_, String>(0)?, "n": r.get::<_, i64>(1)?})))?
        .collect::<rusqlite::Result<_>>()?;
    // M9: checks of the current version that are copies of an earlier check of the same claim.
    let (own, reused, cost_own): (i64, i64, f64) = conn.query_row(
        "SELECT COUNT(*) FILTER (WHERE reused_from IS NULL), COUNT(*) FILTER (WHERE reused_from IS NOT NULL),
                COALESCE(AVG(cost_equiv) FILTER (WHERE reused_from IS NULL), 0)
         FROM claim_check WHERE model = ?1 AND version = ?2",
        params![cfg.check_model_name(), cfg.check_version],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let reuse = json!({"own": own, "reused": reused, "saved_equiv": reused as f64 * cost_own});
    Ok(json!({"config": config_json(&cfg), "counts": counts, "nights": nights, "failed": failed, "sample": sample, "eta": eta, "stale": stale, "reuse": reuse}))
}

pub(crate) fn config_json(c: &Config) -> Value {
    json!({
        "start": c.start_hhmm, "until": c.until_hhmm, "budget": c.budget, "weekly_cap": c.weekly_cap, "weekly_ceiling": c.weekly_ceiling,
        "check_share": c.check_share, "pause_when_active": c.pause_when_active, "jobs": c.jobs, "frozen": c.frozen,
        "extract_model": c.extract_model, "batch": c.batch, "prompt_version": c.prompt_version, "faith_model": c.faith_model,
        "check_model": c.check_model, "check_version": c.check_version, "sample_seed": c.sample_seed,
        "sample_per_stratum": c.sample_per_stratum, "reuse_checks": c.reuse_checks, "reuse_gate": c.reuse_gate,
        "versions": {"extract": c.v_extract(), "faith": c.v_faith(), "check": c.v_check()},
    })
}

pub fn print_config(c: &Config) {
    let v = config_json(c);
    for (k, val) in v.as_object().into_iter().flatten().filter(|(k, _)| *k != "versions") {
        println!("{k:<20} {}", val.as_str().map_or(val.to_string(), str::to_string));
    }
    println!("{:<20} extract {}, faith {}, check {}", "versions", c.v_extract(), c.v_faith(), c.v_check());
}

pub fn print_status(v: &Value) {
    println!("Queue (stage / status / priority: n)");
    for c in v["counts"].as_array().into_iter().flatten() {
        println!("  {:<8} {:<8} P{}  {:>7}", c["stage"].as_str().unwrap_or(""), c["status"].as_str().unwrap_or(""), c["priority"], c["n"]);
    }
    if v["reuse"]["reused"].as_i64().unwrap_or(0) > 0 {
        println!("  (check reuse: {} copied from earlier checks of the same claim, {} own; ≈ ${:.2} saved)",
            v["reuse"]["reused"], v["reuse"]["own"], v["reuse"]["saved_equiv"].as_f64().unwrap_or(0.0));
    }
    for st in v["stale"].as_array().into_iter().flatten() {
        println!("  (stale: {} pending jobs of old version {} — not run while the config uses other versions)", st["n"], st["version"].as_str().unwrap_or(""));
    }
    println!("\nETA (remaining / median per night = nights)");
    for (stage, e) in v["eta"].as_object().into_iter().flatten() {
        let n = e["nights"].as_f64().map_or("unknown".to_string(), |n| format!("{n:.1} nights"));
        println!("  {stage:<8} {:>7} remaining, {}", e["remaining"], n);
    }
    println!("\nLast nights");
    let nights = v["nights"].as_array().cloned().unwrap_or_default();
    if nights.is_empty() {
        println!("  (none yet)");
    }
    for n in nights {
        println!(
            "  #{} {} .. {}  {}  calls {} ${:.2}  x/f/c {}/{}/{}  failed {}",
            n["id"], n["started_at"].as_str().unwrap_or("-"), n["ended_at"].as_str().unwrap_or("-"), n["stop_reason"].as_str().unwrap_or("-"),
            n["calls"], n["cost_equiv"].as_f64().unwrap_or(0.0), n["done_extract"], n["done_faith"], n["done_check"], n["failed"]
        );
    }
    println!("\nSample (passed faithfulness / target; sampled incl. awaiting faith)");
    for s in v["sample"].as_array().into_iter().flatten() {
        println!("  {:<40} {:>4} / {}   (sampled {})", s["stratum"].as_str().unwrap_or(""), s["passed"], s["target"], s["sampled"]);
    }
    let failed = v["failed"].as_array().cloned().unwrap_or_default();
    println!("\nFailed jobs: {}", failed.len());
    for f in failed {
        println!("  #{} {} {}: {}", f["id"], f["stage"].as_str().unwrap_or(""), f["item"].as_str().unwrap_or(""), f["error"].as_str().unwrap_or(""));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::HashSet;
    const TODAY: &str = "2026-11-30";

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA).unwrap();
        ensure_tables(&c).unwrap();
        c
    }

    fn add_speech(c: &Connection, id: &str, wp: i64, party: &str, date: &str) {
        c.execute(
            "INSERT INTO speech(id, rede_id, source, wahlperiode, session, date, party, text) VALUES (?1, ?1, 'bt-xml', ?2, 1, ?3, ?4, 'Text')",
            params![id, wp, date, party],
        )
        .unwrap();
        c.execute(
            "INSERT INTO metrics(speech_id, version, n_tokens, n_types) VALUES (?1, ?2, 500, 300)",
            params![id, crate::analyze::METRICS_VERSION],
        )
        .unwrap();
    }

    /// WP 21: parties A and B with 100 old speeches each (ids a0.., b0..; dates in 2026-01..04),
    /// plus `fresh` new speeches of A on 2026-11-2x (ids an0..).
    fn corpus(c: &Connection, fresh: usize) {
        for p in ["a", "b"] {
            for i in 0..100 {
                add_speech(c, &format!("{p}{i}"), 21, &p.to_uppercase(), &format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28));
            }
        }
        for i in 0..fresh {
            add_speech(c, &format!("an{i}"), 21, "A", &format!("2026-11-{:02}", 17 + i));
        }
    }

    fn extract(c: &Connection, cfg: &Config, id: &str, n_claims: usize) {
        let p = cfg.pipeline();
        let claims: Vec<Value> = (0..n_claims).map(|i| json!({"q": format!("q{i}"), "c": format!("c{i}")})).collect();
        c.execute(
            "INSERT INTO claim_pilot VALUES (?1, ?2, ?3, ?4, 500, 0, 0, 0, 0, 0, ?5, 'now')",
            params![id, p.ref_model(), p.prompt_version, p.ref_variant(), json!({"claims": claims}).to_string()],
        )
        .unwrap();
    }

    fn faith(c: &Connection, cfg: &Config, key: &str, asserted: bool, faithful: &str) {
        let p = cfg.pipeline();
        c.execute(
            "INSERT OR REPLACE INTO claim_faith VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, '', NULL, 'now')",
            params![key, p.ref_model(), p.ref_variant(), p.prompt_version, cfg.faith_model_name(), asserted, faithful],
        )
        .unwrap();
    }

    fn n_jobs(c: &Connection, stage: &str) -> i64 {
        c.query_row("SELECT COUNT(*) FROM job WHERE stage = ?1", [stage], |r| r.get(0)).unwrap()
    }
    fn prio(c: &Connection, stage: &str, item: &str) -> Option<i64> {
        c.query_row("SELECT priority FROM job WHERE stage = ?1 AND item = ?2", [stage, item], |r| r.get(0)).optional().unwrap()
    }
    fn job_id(c: &Connection, stage: &str, item: &str) -> i64 {
        c.query_row("SELECT id FROM job WHERE stage = ?1 AND item = ?2", [stage, item], |r| r.get(0)).unwrap()
    }
    fn status_of(c: &Connection, id: i64) -> (String, i64) {
        c.query_row("SELECT status, attempts FROM job WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    #[test]
    fn config_defaults_versions_and_log() {
        let c = db();
        let cfg = Config::load(&c).unwrap();
        assert_eq!(cfg.v_extract(), "x1-haiku-b5");
        assert_eq!(cfg.v_faith(), "f-haiku-x1");
        assert_eq!(cfg.v_check(), "c5-haiku-x1");
        assert!(set(&c, "budget", "12", "manual").unwrap());
        assert!(!set(&c, "budget", "12", "manual").unwrap());
        assert!(set(&c, "jobs", "3", "manual").is_err());
        let log: (String, String, String) = c.query_row("SELECT field, old, new FROM night_config_log", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(log, ("budget".into(), "10.0".into(), "12.0".into()));
        assert_eq!(Config::load(&c).unwrap().budget, 12.0);
    }

    #[test]
    fn fnv_is_stable() {
        // FNV-1a-64 reference value for "a"
        assert_eq!(fnv1a64(&[b"a"]), 0xaf63dc4c8601ec8c);
        assert_eq!(claim_rank(1, "x#0"), fnv1a64(&[b"1x#0"]));
    }

    #[test]
    fn enqueue_twice_same_count_and_priorities() {
        let c = db();
        corpus(&c, 4);
        let cfg = Config::load(&c).unwrap();
        let s1 = enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(s1.eligible, 204);
        assert_eq!(n_jobs(&c, "extract"), 204);
        // P1 for the new speeches, P4 for the rest
        assert_eq!(prio(&c, "extract", "an0"), Some(1));
        assert_eq!(prio(&c, "extract", "a0"), Some(4));
        let s2 = enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!((s2.new_extract, s2.new_faith, s2.new_check), (0, 0, 0));
        assert_eq!(n_jobs(&c, "extract"), 204);
        // 'new' targets: newest 3 of party A in that ISO week range (4 fresh speeches on 17..20 Nov = one week)
        let t: i64 = c.query_row("SELECT COUNT(*) FROM check_target WHERE source = 'new'", [], |r| r.get(0)).unwrap();
        assert_eq!(t, 3);
    }

    #[test]
    fn promotion_but_no_demotion() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(prio(&c, "extract", "a5"), Some(4));
        request_speeches(&c, &["a5".into()]).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(prio(&c, "extract", "a5"), Some(2));
        // a direct "demotion" attempt keeps the better priority; a done job is untouched
        add_job(&c, "extract", "a5", 4, &cfg.v_extract()).unwrap();
        assert_eq!(prio(&c, "extract", "a5"), Some(2));
        let id = job_id(&c, "extract", "a5");
        c.execute("UPDATE job SET status = 'done' WHERE id = ?1", [id]).unwrap();
        add_job(&c, "extract", "a5", 1, &cfg.v_extract()).unwrap();
        assert_eq!(prio(&c, "extract", "a5"), Some(2));
        assert_eq!(n_jobs(&c, "extract"), 200);
    }

    #[test]
    fn version_tags_isolate_pipelines() {
        let c = db();
        corpus(&c, 0);
        let mut cfg = Config { sample_per_stratum: 0, ..Config::load(&c).unwrap() };
        set(&c, "sample_per_stratum", "0", "manual").unwrap();
        extract(&c, &cfg, "a1", 2);
        request_speeches(&c, &["a1".into()]).unwrap();
        faith(&c, &cfg, "a1#0", true, "ja");
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(n_jobs(&c, "check"), 1);
        let old = job_id(&c, "check", "a1#0");
        c.execute("UPDATE job SET status = 'done' WHERE id = ?1", [old]).unwrap();
        set(&c, "check_version", "6", "manual").unwrap();
        cfg = Config::load(&c).unwrap();
        faith(&c, &cfg, "a1#1", false, "ja");
        c.execute("UPDATE job SET status = 'done' WHERE stage = 'faith'", []).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(n_jobs(&c, "check"), 2);
        assert_eq!(status_of(&c, old).0, "done");
        let versions: Vec<String> = c.prepare("SELECT version FROM job WHERE stage = 'check' ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(versions, vec!["c5-haiku-x1", "c6-haiku-x1"]);
        // next_task only serves the current version
        let t = next_task(&c, &cfg, &Spend::default()).unwrap();
        assert!(matches!(t, Some(Task::Check { ref claim_key, .. }) if claim_key == "a1#0"));
        // an extraction under another prompt version is a different job and a different extraction
        set(&c, "prompt_version", "2", "manual").unwrap();
        enqueue(&c, &Config::load(&c).unwrap(), TODAY).unwrap();
        assert_eq!(n_jobs(&c, "extract"), 399); // 199 (a1 already extracted under v1) + 200
    }

    fn put_job(c: &Connection, cfg: &Config, stage: &str, item: &str, p: i64) {
        add_job(c, stage, item, p, &version_of(cfg, stage)).unwrap();
    }

    #[test]
    fn next_task_priority_order() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap();
        put_job(&c, &cfg, "extract", "a1", 4);
        put_job(&c, &cfg, "check", "a2#0", 3);
        put_job(&c, &cfg, "faith", "a3", 3);
        put_job(&c, &cfg, "check", "a4#1", 2);
        put_job(&c, &cfg, "extract", "a5", 2);
        put_job(&c, &cfg, "faith", "a6", 1);
        let sp = Spend::default();
        let mut order = Vec::new();
        while let Some(t) = next_task(&c, &cfg, &sp).unwrap() {
            let (ids, label) = match &t {
                Task::Extract { job_ids, speech_ids } => (job_ids.clone(), format!("x:{}", speech_ids.join(","))),
                Task::Faith { job_id, speech_id } => (vec![*job_id], format!("f:{speech_id}")),
                Task::Check { job_id, claim_key, speech_id } => {
                    assert_eq!(speech_id, claim_key.split('#').next().unwrap());
                    (vec![*job_id], format!("c:{claim_key}"))
                }
            };
            for id in ids {
                c.execute("UPDATE job SET status = 'done' WHERE id = ?1", [id]).unwrap();
            }
            order.push(label);
        }
        // P1 faith, P2 extract before P2 check, then P3 faith before check, with spend 0 both
        // sides tie -> check side, finally P4 extract
        assert_eq!(order, vec!["f:a6", "x:a5", "c:a4#1", "f:a3", "c:a2#0", "x:a1"]);
    }

    #[test]
    fn extract_batches_same_priority_newest_first() {
        let c = db();
        corpus(&c, 0);
        let mut cfg = Config::load(&c).unwrap();
        set(&c, "batch", "3", "manual").unwrap();
        cfg = Config { batch: 3, ..cfg };
        // a99 is the newest, then a98, ... ; two P1 jobs of old speeches, five P4 jobs
        for i in 90..95 {
            put_job(&c, &cfg, "extract", &format!("a{i}"), 4);
        }
        put_job(&c, &cfg, "extract", "a1", 1);
        put_job(&c, &cfg, "extract", "a2", 1);
        let Some(Task::Extract { speech_ids, .. }) = next_task(&c, &cfg, &Spend::default()).unwrap() else { panic!() };
        assert_eq!(speech_ids, vec!["a2", "a1"]); // only the 2 P1 jobs, never mixed with P4
        for id in ["a1", "a2"] {
            c.execute("UPDATE job SET status = 'done' WHERE item = ?1", [id]).unwrap();
        }
        let Some(Task::Extract { speech_ids, job_ids }) = next_task(&c, &cfg, &Spend::default()).unwrap() else { panic!() };
        assert_eq!(speech_ids, vec!["a94", "a93", "a92"]);
        assert_eq!(job_ids.len(), 3);
    }

    #[test]
    fn check_share_and_spillover() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap(); // budget 10, share 0.5 -> 5 / 5
        put_job(&c, &cfg, "check", "a1#0", 3);
        put_job(&c, &cfg, "extract", "a2", 4);
        let kind = |s: Spend| match next_task(&c, &cfg, &s).unwrap().unwrap() {
            Task::Extract { .. } => "extract",
            Task::Check { .. } => "check",
            Task::Faith { .. } => "faith",
        };
        assert_eq!(kind(Spend { check: 0.0, extract: 0.0 }), "check");
        assert_eq!(kind(Spend { check: 3.0, extract: 1.0 }), "extract");
        assert_eq!(kind(Spend { check: 1.0, extract: 3.0 }), "check");
        // share 0.8: check target 8, extract target 2
        let c80 = Config { check_share: 0.8, ..cfg.clone() };
        assert_eq!(match next_task(&c, &c80, &Spend { check: 4.0, extract: 1.5 }).unwrap().unwrap() { Task::Extract { .. } => "extract", _ => "check" }, "check");
        // spillover: only one side has work, whatever the spend
        c.execute("UPDATE job SET status = 'done' WHERE stage = 'check'", []).unwrap();
        assert_eq!(kind(Spend { check: 0.0, extract: 99.0 }), "extract");
        c.execute("UPDATE job SET status = 'done' WHERE stage = 'extract'", []).unwrap();
        put_job(&c, &cfg, "faith", "a3", 3);
        assert_eq!(kind(Spend { check: 99.0, extract: 0.0 }), "faith");
        // share 0: extraction only unless it has nothing
        let c0 = Config { check_share: 0.0, ..cfg.clone() };
        put_job(&c, &cfg, "extract", "a4", 4);
        assert!(matches!(next_task(&c, &c0, &Spend::default()).unwrap().unwrap(), Task::Extract { .. }));
    }

    #[test]
    fn downstream_extract_then_faith_then_check() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config { sample_per_stratum: 0, ..Config::load(&c).unwrap() }; // no sample walk here
        request_speeches(&c, &["a1".into()]).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(n_jobs(&c, "faith"), 0);
        let xid = job_id(&c, "extract", "a1");
        assert_eq!(prio(&c, "extract", "a1"), Some(2));
        // extraction of a target speech and of a non-target speech finishes
        extract(&c, &cfg, "a1", 3);
        extract(&c, &cfg, "a2", 3);
        complete(&c, &cfg, &[xid], &JobUsage { cost_equiv: 0.1, ..Default::default() }, 1).unwrap();
        complete(&c, &cfg, &[job_id(&c, "extract", "a2")], &JobUsage::default(), 1).unwrap();
        assert_eq!(prio(&c, "faith", "a1"), Some(2));
        assert_eq!(prio(&c, "faith", "a2"), None); // not a target: no faith job
        assert_eq!(n_jobs(&c, "check"), 0);
        // faith: claim 0 ok, 1 not asserted, 2 faithful 'teilweise'
        faith(&c, &cfg, "a1#0", true, "ja");
        faith(&c, &cfg, "a1#1", false, "ja");
        faith(&c, &cfg, "a1#2", true, "teilweise");
        complete(&c, &cfg, &[job_id(&c, "faith", "a1")], &JobUsage::default(), 1).unwrap();
        assert_eq!(n_jobs(&c, "check"), 1);
        assert_eq!(prio(&c, "check", "a1#0"), Some(2));
        // converges the same way via enqueue, and an existing check result prevents a job
        faith(&c, &cfg, "a1#2", true, "ja");
        c.execute(
            "INSERT INTO claim_check(claim_key, model, version, verdict, sources, created_at) VALUES ('a1#2', 'claude-cli/haiku', 5, 'bestätigt', '[]', 'now')",
            [],
        )
        .unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(n_jobs(&c, "check"), 1);
    }

    #[test]
    fn sample_targets_only_check_sampled_claims() {
        let c = db();
        corpus(&c, 0);
        let mut cfg = Config::load(&c).unwrap();
        set(&c, "sample_per_stratum", "2", "manual").unwrap();
        cfg.sample_per_stratum = 2;
        // 5 claims in one speech of stratum A|21; only the 2 best-ranked get sampled
        extract(&c, &cfg, "a1", 5);
        let st = enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(st.sample_claims, 2);
        assert_eq!(prio(&c, "faith", "a1"), Some(3));
        let sampled: Vec<String> = c.prepare("SELECT claim_key FROM sample_claim ORDER BY rank").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        for k in 0..5 {
            faith(&c, &cfg, &format!("a1#{k}"), true, "ja");
        }
        complete(&c, &cfg, &[job_id(&c, "faith", "a1")], &JobUsage::default(), 1).unwrap();
        let checks: HashSet<String> = c.prepare("SELECT item FROM job WHERE stage = 'check'").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        assert_eq!(checks, sampled.into_iter().collect::<HashSet<_>>());
        assert!(c.query_row("SELECT COUNT(*) FROM job WHERE stage = 'check' AND priority = 3", [], |r| r.get::<_, i64>(0)).unwrap() == 2);
        // a manual target on the same speech checks all faithful claims
        request_speeches(&c, &["a1".into()]).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(n_jobs(&c, "check"), 5);
    }

    #[test]
    fn sample_walk_deterministic_and_tops_up() {
        let c = db();
        corpus(&c, 0);
        set(&c, "sample_per_stratum", "3", "manual").unwrap();
        let cfg = Config::load(&c).unwrap();
        for i in 0..6 {
            extract(&c, &cfg, &format!("a{i}"), 2);
        }
        let keys = |c: &Connection| -> Vec<String> {
            c.prepare("SELECT claim_key FROM sample_claim ORDER BY rank").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        enqueue(&c, &cfg, TODAY).unwrap();
        let first = keys(&c);
        assert_eq!(first.len(), 3);
        enqueue(&c, &cfg, TODAY).unwrap();
        assert_eq!(keys(&c), first);
        // same seed, fresh DB -> same sample; another seed -> (almost surely) another one
        let c2 = db();
        corpus(&c2, 0);
        for i in 0..6 {
            extract(&c2, &cfg, &format!("a{i}"), 2);
        }
        enqueue(&c2, &cfg, TODAY).unwrap();
        assert_eq!(keys(&c2), first);
        // the top-ranked claim fails faithfulness, a second passes, a third has no verdict yet
        faith(&c, &cfg, &first[0], true, "nein");
        faith(&c, &cfg, &first[1], true, "ja");
        enqueue(&c, &cfg, TODAY).unwrap();
        let second = keys(&c);
        assert_eq!(second.len(), 3);
        assert!(!second.contains(&first[0]));
        assert!(second.contains(&first[1]) && second.contains(&first[2]));
        assert_eq!(prio(&c, "check", &first[1]), Some(3));
        let st = status(&c).unwrap();
        let a21 = st["sample"].as_array().unwrap().iter().find(|s| s["stratum"] == "A|21").unwrap();
        assert_eq!((a21["passed"].as_i64(), a21["target"].as_i64()), (Some(1), Some(3)));
    }

    #[test]
    fn lifecycle_fail_release_reset_requeue() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap();
        put_job(&c, &cfg, "faith", "a1", 3);
        let id = job_id(&c, "faith", "a1");
        mark_running(&c, &[id], 7).unwrap();
        assert_eq!(status_of(&c, id), ("running".into(), 0));
        release(&c, id).unwrap();
        assert_eq!(status_of(&c, id), ("pending".into(), 0));
        mark_running(&c, &[id], 7).unwrap();
        assert_eq!(reset_stale(&c).unwrap(), 1);
        assert_eq!(status_of(&c, id), ("pending".into(), 0));
        fail(&c, id, "boom", 7).unwrap();
        fail(&c, id, "boom", 7).unwrap();
        assert_eq!(status_of(&c, id), ("pending".into(), 2));
        fail(&c, id, "boom 3", 7).unwrap();
        assert_eq!(status_of(&c, id), ("failed".into(), 3));
        assert!(next_task(&c, &cfg, &Spend::default()).unwrap().is_none());
        let st = status(&c).unwrap();
        assert_eq!(st["failed"][0]["error"], "boom 3");
        assert_eq!(requeue(&c, "failed").unwrap(), 1);
        assert_eq!(status_of(&c, id), ("pending".into(), 0));
        assert!(next_task(&c, &cfg, &Spend::default()).unwrap().is_some());
    }

    #[test]
    fn complete_splits_usage_and_spend() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap();
        put_job(&c, &cfg, "extract", "a1", 4);
        put_job(&c, &cfg, "extract", "a2", 4);
        put_job(&c, &cfg, "check", "a3#0", 3);
        let ids = [job_id(&c, "extract", "a1"), job_id(&c, "extract", "a2")];
        mark_running(&c, &ids, 3).unwrap();
        complete(&c, &cfg, &ids, &JobUsage { cost_equiv: 0.5, seconds: 20.0, input_tokens: 100, output_tokens: 50, calls: 1, model_ids: "m".into() }, 3).unwrap();
        let cid = job_id(&c, "check", "a3#0");
        complete(&c, &cfg, &[cid], &JobUsage { cost_equiv: 0.25, ..Default::default() }, 3).unwrap();
        let (cost, inp): (f64, i64) = c.query_row("SELECT cost_equiv, input_tokens FROM job WHERE id = ?1", [ids[0]], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((cost, inp), (0.25, 50));
        let s = Spend::of_run(&c, 3).unwrap();
        assert!((s.extract - 0.5).abs() < 1e-9 && (s.check - 0.25).abs() < 1e-9);
    }

    #[test]
    fn status_eta_uses_median_of_nights() {
        let c = db();
        corpus(&c, 0);
        let cfg = Config::load(&c).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        let st = status(&c).unwrap();
        assert!(st["eta"]["extract"]["nights"].is_null());
        for d in [100, 200, 300] {
            c.execute("INSERT INTO night_run(done_extract, done_faith, done_check) VALUES (?1, 0, 0)", [d]).unwrap();
        }
        let st = status(&c).unwrap();
        assert_eq!(st["eta"]["extract"]["median_per_night"], 200.0);
        assert_eq!(st["eta"]["extract"]["nights"], 1.0); // 200 pending / 200
        assert!(st["eta"]["faith"]["nights"].is_null() || st["eta"]["faith"]["remaining"] == 0);
        assert_eq!(st["nights"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn status_ignores_jobs_of_old_versions() {
        let c = db();
        corpus(&c, 0);
        let mut cfg = Config::load(&c).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        let before = status(&c).unwrap()["eta"]["extract"]["remaining"].as_i64().unwrap();
        assert!(before > 0);
        // switch the extraction prompt: the old jobs become stale, the new version is enqueued
        cfg.prompt_version += 1;
        c.execute("UPDATE night_config SET prompt_version = ?1", [cfg.prompt_version]).unwrap();
        enqueue(&c, &cfg, TODAY).unwrap();
        let st = status(&c).unwrap();
        assert_eq!(st["eta"]["extract"]["remaining"].as_i64().unwrap(), before);
        let total: i64 = st["counts"].as_array().unwrap().iter().filter(|x| x["stage"] == "extract").map(|x| x["n"].as_i64().unwrap()).sum();
        assert_eq!(total, before);
        assert_eq!(st["stale"][0]["n"].as_i64().unwrap(), before);
    }
}

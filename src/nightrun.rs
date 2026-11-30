//! The night runner (`btvocab night run`): works through the job queue of `nightly.rs` one job at a
//! time, inside a time window and a budget, and stops cleanly (docs/nightly-factcheck-spec.md §5,
//! docs/nightly-implementation-plan.md M4).
//!
//! Stop conditions, checked before every job (first match ends the night): shutdown signal, window
//! end, night budget, weekly cap, queue empty, window end for the next job's expected duration
//! (2 × median), user active until window end. After a job: usage-limit hit, failure rate > 20 %.
//! A running job is never interrupted by the runner itself; on SIGTERM it finishes (systemd unit
//! uses KillMode=mixed) and jobs killed anyway go back to pending at the next start.
//!
//! Time, the process table and the job execution are traits, so the stop logic is tested with a
//! fake clock and a fake executor.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use crate::claims::{self, JobUsage, PilotSpeech};
use crate::nightly::{self, Config, Spend, Task};

/// Set by the SIGTERM/SIGINT handler; the loop stops before the next job.
pub static STOP: AtomicBool = AtomicBool::new(false);

const PAUSE_POLL: Duration = Duration::from_secs(300);
const MIN_JOBS_FOR_ERROR_RATE: u32 = 10;
const MAX_FAILURE_RATE: f64 = 0.2;

pub trait Clock {
    fn now(&self) -> jiff::ZonedDateTime;
    fn sleep(&self, d: Duration);
}

/// Time zone of the night window ("01:00–10:00" means German time), override: BTVOCAB_TZ.
pub const NIGHT_TZ: &str = "Europe/Berlin";

pub fn night_tz() -> String {
    std::env::var("BTVOCAB_TZ").unwrap_or_else(|_| NIGHT_TZ.to_string())
}

pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> jiff::ZonedDateTime {
        let now = jiff::ZonedDateTime::now();
        now.in_tz(&night_tz()).unwrap_or(now)
    }
    fn sleep(&self, d: Duration) {
        // Sleep in short steps so a shutdown signal is noticed quickly.
        let end = std::time::Instant::now() + d;
        while std::time::Instant::now() < end && !STOP.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(1).min(end - std::time::Instant::now()));
        }
    }
}

/// Is somebody using Claude interactively on this machine?
pub trait ActiveProbe {
    fn active(&self) -> bool;
}

/// Any process named `claude` that is not a descendant of this runner (spec §5.2).
pub struct ProcProbe;
impl ActiveProbe for ProcProbe {
    fn active(&self) -> bool {
        !foreign_claude_pids(std::process::id()).is_empty()
    }
}

/// Pids of `claude` processes that are not descendants of `own`.
pub fn foreign_claude_pids(own: u32) -> Vec<u32> {
    let mut parent = std::collections::HashMap::new();
    let mut claude = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else { return vec![] };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else { continue };
        let Some((comm, ppid)) = parse_stat(&stat) else { continue };
        parent.insert(pid, ppid);
        if comm == "claude" {
            claude.push(pid);
        }
    }
    claude.into_iter().filter(|&p| !descends_from(p, own, &parent)).collect()
}

/// (comm, ppid) from a `/proc/<pid>/stat` line. comm is in parentheses and may contain spaces.
pub fn parse_stat(stat: &str) -> Option<(&str, u32)> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let comm = &stat[open + 1..close];
    let ppid = stat[close + 1..].split_whitespace().nth(1)?.parse().ok()?;
    Some((comm, ppid))
}

fn descends_from(mut pid: u32, ancestor: u32, parent: &std::collections::HashMap<u32, u32>) -> bool {
    for _ in 0..64 {
        if pid == ancestor {
            return true;
        }
        match parent.get(&pid) {
            Some(&p) if p != 0 && p != pid => pid = p,
            _ => return false,
        }
    }
    false
}

/// Result of one task: the usage and the items that produced a result (speech ids for
/// extraction; the speech id / claim key for faith / check, or nothing if the reply lacked it).
pub type TaskResult = Result<(JobUsage, Vec<String>)>;
/// A finished task, keyed by its first job id.
pub type Finished = (i64, TaskResult);

/// Runs tasks. `run` is synchronous; an executor that can run several tasks at once also
/// implements `spawn` (start in the background, send the result on `tx`, return true).
pub trait Executor {
    fn run(&mut self, conn: &Connection, cfg: &Config, task: &Task) -> TaskResult;
    fn spawn(&mut self, _cfg: &Config, _task: &Task, _tx: &std::sync::mpsc::Sender<Finished>) -> bool {
        false
    }
}

pub struct ClaudeExecutor {
    pub data_dir: PathBuf,
}

impl Executor for ClaudeExecutor {
    fn run(&mut self, conn: &Connection, cfg: &Config, task: &Task) -> TaskResult {
        run_task(conn, &self.data_dir, cfg, task)
    }

    /// One thread per task with its own SQLite connection (WAL; the runner's connection stays on
    /// the main thread and does all queue bookkeeping).
    fn spawn(&mut self, cfg: &Config, task: &Task, tx: &std::sync::mpsc::Sender<Finished>) -> bool {
        let (dd, cfg, task, tx) = (self.data_dir.clone(), cfg.clone(), task.clone(), tx.clone());
        std::thread::spawn(move || {
            let key = task_jobs(&task)[0].0;
            let r = crate::db::open(&crate::db::db_path(&dd)).and_then(|conn| run_task(&conn, &dd, &cfg, &task));
            let _ = tx.send((key, r));
        });
        true
    }
}

/// Run one task on `conn` (the runner's connection, or a worker thread's own).
fn run_task(conn: &Connection, data_dir: &std::path::Path, cfg: &Config, task: &Task) -> TaskResult {
    let p = cfg.pipeline();
    match task {
        Task::Extract { speech_ids, .. } => {
            let speeches = claims::speeches_by_id(conn, speech_ids)?;
            claims::extract_job(conn, data_dir, &p, &speeches)
        }
        Task::Faith { speech_id, .. } => {
            let s = one_speech(conn, speech_id)?;
            let u = claims::faith_job(conn, data_dir, &p, &s)?;
            let ok = faith_complete(conn, cfg, speech_id)?;
            Ok((u, if ok { vec![speech_id.clone()] } else { vec![] }))
        }
        Task::Check { speech_id, claim_key, .. } => {
            let s = one_speech(conn, speech_id)?;
            let u = claims::check_job(conn, data_dir, &p, &s, claim_key)?;
            let ok: bool = conn.query_row(
                "SELECT COUNT(*) > 0 FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3",
                params![claim_key, format!("claude-cli/{}", cfg.check_model), cfg.check_version],
                |r| r.get(0),
            )?;
            Ok((u, if ok { vec![claim_key.clone()] } else { vec![] }))
        }
    }
}

/// Median cost of one job of a stage (last 200 with a call), 0 if unknown.
fn median_cost(conn: &Connection, stage: &str) -> Result<f64> {
    let mut xs: Vec<f64> = conn
        .prepare("SELECT cost_equiv FROM job WHERE stage = ?1 AND status = 'done' AND cost_equiv > 0 ORDER BY updated_at DESC LIMIT 200")?
        .query_map([stage], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(crate::stats::median(&mut xs).unwrap_or(0.0))
}

/// Cost per hour of ONE job slot: Σ cost ÷ Σ seconds of the last 200 jobs with a call.
fn cost_per_slot_hour(conn: &Connection) -> Result<Option<f64>> {
    let (cost, secs, n): (f64, f64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(cost_equiv), 0), COALESCE(SUM(seconds), 0), COUNT(*) FROM
           (SELECT cost_equiv, seconds FROM job WHERE status = 'done' AND seconds > 0 AND cost_equiv > 0 ORDER BY updated_at DESC LIMIT 200)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    Ok((n >= 5 && secs > 0.0).then(|| cost / secs * 3600.0))
}

/// Parallel job slots: "1", "2", or "auto" = 2 when the budget left could not be spent with one
/// slot in the time left (and nobody uses Claude here), else 1.
fn slots(conn: &Connection, cfg: &Config, budget_left: f64, hours_left: f64, user_active: bool) -> Result<usize> {
    Ok(match cfg.jobs.as_str() {
        "2" => 2,
        "auto" if !user_active => match cost_per_slot_hour(conn)? {
            Some(rate) if rate > 0.0 && budget_left / rate > hours_left * 1.1 => 2,
            _ => 1,
        },
        _ => 1,
    })
}

fn one_speech(conn: &Connection, id: &str) -> Result<PilotSpeech> {
    claims::speeches_by_id(conn, &[id.to_string()])?.into_iter().next().with_context(|| format!("speech {id} not found"))
}

/// Every extracted claim of the speech has a faithfulness verdict for the current pipeline.
fn faith_complete(conn: &Connection, cfg: &Config, speech_id: &str) -> Result<bool> {
    let p = cfg.pipeline();
    let reply: Option<String> = conn
        .query_row(
            "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
            params![speech_id, p.ref_model(), p.ref_variant(), p.prompt_version],
            |r| r.get(0),
        )
        .optional()?;
    let Some(reply) = reply else { return Ok(false) };
    let n = serde_json::from_str::<Value>(&reply)?["claims"].as_array().map_or(0, |a| a.len()) as i64;
    let judged: i64 = conn.query_row(
        "SELECT COUNT(*) FROM claim_faith WHERE claim_key LIKE ?1 || '#%' AND ref_model = ?2 AND ref_variant = ?3
           AND prompt_version = ?4 AND model = ?5",
        params![speech_id, p.ref_model(), p.ref_variant(), p.prompt_version, format!("claude-cli/{}", cfg.faith_model)],
        |r| r.get(0),
    )?;
    Ok(judged >= n)
}

/// One-night overrides from `night run` flags (spec §5.1a).
#[derive(Debug, Default, Clone)]
pub struct Overrides {
    pub until: Option<String>,
    pub budget: Option<f64>,
    pub weekly_cap: Option<f64>,
    /// Some(false): don't pause while Claude is in use (manual daytime runs).
    pub pause_when_active: Option<bool>,
    /// Started by hand (admin page): does not use up the scheduled window, never calibrates.
    pub manual: bool,
    /// Refuse to start while another runner is alive (real runs; tests share one process).
    pub check_active: bool,
}

impl Overrides {
    fn apply(&self, mut c: Config) -> Config {
        if let Some(u) = &self.until {
            c.until_hhmm = u.clone();
        }
        if let Some(b) = self.budget {
            c.budget = b;
        }
        if let Some(w) = self.weekly_cap {
            c.weekly_cap = w;
        }
        if let Some(p) = self.pause_when_active {
            c.pause_when_active = p;
        }
        c
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub run_id: i64,
    pub stop_reason: String,
    pub calls: u32,
    pub cost_equiv: f64,
    pub done: [u32; 3],
    pub failed: u32,
    pub limit_message: Option<String>,
    /// Most jobs that ran at the same time.
    pub max_parallel: u32,
}

// --- Adaptive calibration (plan §0a.2, M6) ---------------------------------------------------

/// Nights to keep the budget unchanged after a limit hit.
const HOLD_NIGHTS: i64 = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    pub budget: f64,
    pub weekly_cap: f64,
    pub hold: i64,
    /// Why the limits change; None = limits unchanged (hold may still count down).
    pub reason: Option<String>,
}

fn cents(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// New limits after a night (pure). Limit hit → 75 % of that night's spend, weekly cap scaled the
/// same, hold for 3 nights. Night ended on its budget without a hit (and no hold) → +50 % budget
/// and weekly cap (cap never above the ceiling). Anything else → unchanged.
pub fn calibrate(cfg: &Config, hold: i64, s: &RunSummary) -> Calibration {
    let keep = Calibration { budget: cfg.budget, weekly_cap: cfg.weekly_cap, hold: (hold - 1).max(0), reason: None };
    if cfg.frozen {
        return Calibration { hold, ..keep };
    }
    match s.stop_reason.as_str() {
        "limit" => {
            let budget = cents((0.75 * s.cost_equiv).max(0.5));
            let weekly = cents((cfg.weekly_cap * budget / cfg.budget.max(0.01)).min(cfg.weekly_cap));
            Calibration {
                budget,
                weekly_cap: weekly,
                hold: HOLD_NIGHTS,
                reason: Some(format!("usage limit hit after ${:.2} → budget ${budget:.2}, hold {HOLD_NIGHTS} nights", s.cost_equiv)),
            }
        }
        "budget" if hold == 0 => {
            let budget = cents(cfg.budget * 1.5);
            let weekly = cents((cfg.weekly_cap * 1.5).min(cfg.weekly_ceiling));
            Calibration { budget, weekly_cap: weekly, hold: 0, reason: Some(format!("budget ${:.2} used without a limit hit → ${budget:.2}", cfg.budget)) }
        }
        _ => keep,
    }
}

/// Apply `calibrate` to the stored config (logged in night_config_log with reason 'calibration').
pub fn apply_calibration(conn: &Connection, s: &RunSummary) -> Result<Calibration> {
    ensure_tables(conn)?;
    let cfg = Config::load(conn)?;
    let hold: i64 = conn.query_row("SELECT calib_hold FROM night_config WHERE id = 1", [], |r| r.get(0))?;
    let c = calibrate(&cfg, hold, s);
    if let Some(reason) = &c.reason {
        nightly::set(conn, "budget", &c.budget.to_string(), reason)?;
        nightly::set(conn, "weekly_cap", &c.weekly_cap.to_string(), reason)?;
    }
    if c.hold != hold {
        conn.execute("UPDATE night_config SET calib_hold = ?1 WHERE id = 1", [c.hold])?;
    }
    Ok(c)
}

const RUN_COLUMNS: &[(&str, &str)] = &[("cli_version", "TEXT"), ("paused_seconds", "REAL"), ("pid", "INTEGER"), ("manual", "INTEGER"), ("budget", "REAL"), ("until_at", "TEXT")];

/// Is `pid` a live `btvocab … night run` process?
pub fn runner_alive(pid: i64) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| {
        let args: Vec<&[u8]> = c.split(|b| *b == 0).collect();
        args.iter().any(|a| a.ends_with(b"btvocab")) && args.windows(2).any(|w| w[0] == b"night" && w[1] == b"run")
    })
}

/// The run that is going on right now: an open `night_run` row whose process is alive (rows
/// without pid — older runs — count while younger than 10 h).
pub fn active_run(conn: &Connection) -> Result<Option<(i64, Option<i64>)>> {
    let rows: Vec<(i64, Option<i64>, bool)> = conn
        .prepare("SELECT id, pid, julianday('now') - julianday(started_at) < 10.0 / 24 FROM night_run WHERE ended_at IS NULL ORDER BY id DESC")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows.into_iter().find(|(_, pid, young)| pid.map_or(*young, runner_alive)).map(|(id, pid, _)| (id, pid)))
}

/// Start of the window that contains `now`, if `now` is inside [start, until) (the window may
/// cross midnight: 22:00–06:00).
pub fn window_start(now: &jiff::ZonedDateTime, start: &str, until: &str) -> Result<Option<jiff::ZonedDateTime>> {
    let hm = |s: &str| -> Result<(i8, i8)> {
        let (h, m) = s.split_once(':').with_context(|| format!("{s:?} is not HH:MM"))?;
        Ok((h.parse()?, m.parse()?))
    };
    let ((sh, sm), (uh, um)) = (hm(start)?, hm(until)?);
    let t = (now.time().hour(), now.time().minute());
    let (s, u) = ((sh, sm), (uh, um));
    let inside = if s <= u { t >= s && t < u } else { t >= s || t < u };
    if !inside {
        return Ok(None);
    }
    let mut d = now.date().at(sh, sm, 0, 0).to_zoned_datetime(now.time_zone().clone())?;
    if d > *now {
        d = d.checked_sub(jiff::Span::new().days(1))?;
    }
    Ok(Some(d))
}

/// `night run --scheduled` (the timer, every 5 min): why not to start now, or None = start.
pub fn scheduled_skip(conn: &Connection, now: &jiff::ZonedDateTime) -> Result<Option<String>> {
    let cfg = Config::load(conn)?;
    if cfg.frozen {
        return Ok(Some("frozen".into()));
    }
    let Some(ws) = window_start(now, &cfg.start_hhmm, &cfg.until_hhmm)? else {
        return Ok(Some(format!("outside the window {}–{}", cfg.start_hhmm, cfg.until_hhmm)));
    };
    if let Some((id, _)) = active_run(conn)? {
        return Ok(Some(format!("run {id} is active")));
    }
    let ran: Option<i64> = conn
        .query_row("SELECT id FROM night_run WHERE started_at >= ?1 AND COALESCE(manual, 0) = 0 ORDER BY id LIMIT 1", [utc_iso(&ws)], |r| r.get(0))
        .optional()?;
    Ok(ran.map(|id| format!("this window already had run {id}")))
}

pub fn ensure_tables(conn: &Connection) -> Result<()> {
    nightly::ensure_tables(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS night_pause (run_id INTEGER NOT NULL, started_at TEXT NOT NULL, ended_at TEXT, seconds REAL);",
    )?;
    for (col, ty) in RUN_COLUMNS {
        let has: bool =
            conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('night_run') WHERE name = ?1", [col], |r| r.get(0))?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE night_run ADD COLUMN {col} {ty}"))?;
        }
    }
    let has_hold: bool =
        conn.query_row("SELECT COUNT(*) > 0 FROM pragma_table_info('night_config') WHERE name = 'calib_hold'", [], |r| r.get(0))?;
    if !has_hold {
        conn.execute_batch("ALTER TABLE night_config ADD COLUMN calib_hold INTEGER NOT NULL DEFAULT 0")?;
    }
    Ok(())
}

pub(crate) fn utc_iso(z: &jiff::ZonedDateTime) -> String {
    z.timestamp().strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// First occurrence of `hhmm` (local time of `start`) strictly after `start`.
pub fn deadline(start: &jiff::ZonedDateTime, hhmm: &str) -> Result<jiff::ZonedDateTime> {
    let (h, m) = hhmm.split_once(':').with_context(|| format!("window end {hhmm:?} is not HH:MM"))?;
    let (h, m): (i8, i8) = (h.parse()?, m.parse()?);
    let mut d = start.date().at(h, m, 0, 0).to_zoned_datetime(start.time_zone().clone())?;
    if d <= *start {
        d = d.checked_add(jiff::Span::new().days(1))?;
    }
    Ok(d)
}

/// Spend of all nights that started in the last 7 days (incl. the current one, via its row).
fn weekly_spend(conn: &Connection, now: &jiff::ZonedDateTime) -> Result<f64> {
    let since = utc_iso(&now.checked_sub(jiff::Span::new().hours(7 * 24))?);
    Ok(conn.query_row("SELECT COALESCE(SUM(cost_equiv), 0) FROM night_run WHERE started_at >= ?1", [since], |r| r.get(0))?)
}

/// Expected seconds per job of a stage: median of the last 200 done jobs, or a default.
pub(crate) fn median_seconds(conn: &Connection, stage: &str) -> Result<f64> {
    let mut st = conn.prepare(
        "SELECT seconds FROM job WHERE stage = ?1 AND status = 'done' AND seconds > 0 ORDER BY updated_at DESC LIMIT 200",
    )?;
    let mut xs: Vec<f64> = st.query_map([stage], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(if xs.len() >= 5 {
        crate::stats::median(&mut xs).unwrap_or(60.0)
    } else {
        match stage {
            "extract" => 30.0,
            "faith" => 20.0,
            _ => 90.0,
        }
    })
}

/// Mean cost per job of a stage (for `--dry-run`), or a default from the spec's measurements.
fn mean_cost(conn: &Connection, stage: &str) -> Result<f64> {
    let (n, c): (i64, Option<f64>) = conn.query_row(
        "SELECT COUNT(*), AVG(cost_equiv) FROM (SELECT cost_equiv FROM job WHERE stage = ?1 AND status = 'done'
           AND cost_equiv > 0 ORDER BY updated_at DESC LIMIT 200)",
        [stage],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(match (n >= 5, c) {
        (true, Some(c)) => c,
        _ => match stage {
            "extract" => 0.002,
            "faith" => 0.003,
            _ => 0.063,
        },
    })
}

fn task_stage(t: &Task) -> &'static str {
    match t {
        Task::Extract { .. } => "extract",
        Task::Faith { .. } => "faith",
        Task::Check { .. } => "check",
    }
}

/// (job id, item) pairs of a task.
fn task_jobs(t: &Task) -> Vec<(i64, String)> {
    match t {
        Task::Extract { job_ids, speech_ids } => job_ids.iter().copied().zip(speech_ids.iter().cloned()).collect(),
        Task::Faith { job_id, speech_id } => vec![(*job_id, speech_id.clone())],
        Task::Check { job_id, claim_key, .. } => vec![(*job_id, claim_key.clone())],
    }
}

fn label(t: &Task) -> String {
    match t {
        Task::Extract { speech_ids, .. } => format!("extract {}", speech_ids.join(",")),
        Task::Faith { speech_id, .. } => format!("faith {speech_id}"),
        Task::Check { claim_key, .. } => format!("check {claim_key}"),
    }
}

pub struct Runner<'a> {
    pub conn: &'a Connection,
    pub clock: &'a dyn Clock,
    pub probe: &'a dyn ActiveProbe,
    pub exec: &'a mut dyn Executor,
    pub overrides: Overrides,
    pub cli_version: Option<String>,
}

impl Runner<'_> {
    pub fn run(&mut self) -> Result<RunSummary> {
        ensure_tables(self.conn)?;
        // First: is another runner alive? Then nothing of its state may be touched (its running
        // jobs are not stale).
        let live = active_run(self.conn)?.map(|(id, _)| id);
        if let Some(id) = live.filter(|_| self.overrides.check_active) {
            anyhow::bail!("night run {id} is still active — not starting a second runner");
        }
        let stale = nightly::reset_stale(self.conn)?;
        if stale > 0 {
            eprintln!("night: {stale} job(s) of an earlier run back to pending");
        }
        // Runs that were killed hard never wrote their end (a live runner is never touched).
        self.conn.execute("UPDATE night_run SET stop_reason = 'killed', ended_at = started_at WHERE ended_at IS NULL AND id IS NOT ?1", [live])?;
        let start = self.clock.now();
        self.conn.execute(
            "INSERT INTO night_run (started_at, calls, cost_equiv, input_tokens, output_tokens, done_extract, done_faith,
               done_check, failed, cli_version, paused_seconds, pid, manual) VALUES (?1, 0, 0, 0, 0, 0, 0, 0, 0, ?2, 0, ?3, ?4)",
            params![utc_iso(&start), self.cli_version, std::process::id() as i64, self.overrides.manual],
        )?;
        let run_id = self.conn.last_insert_rowid();
        let mut s = RunSummary { run_id, stop_reason: String::new(), calls: 0, cost_equiv: 0.0, done: [0; 3], failed: 0, limit_message: None, max_parallel: 0 };
        let (mut spend, mut tokens, mut paused) = (Spend::default(), (0u64, 0u64), 0.0f64);
        // Jobs in flight: (first job id, all job ids, task, expected cost). Results come back on
        // `rx` — from executor threads, or sent right away for synchronous executors.
        let (tx, rx) = std::sync::mpsc::channel::<Finished>();
        let mut in_flight: Vec<(i64, Vec<i64>, Task, f64)> = Vec::new();
        let mut stopping: Option<&'static str> = None;
        let reason = loop {
            let cfg = self.overrides.apply(Config::load(self.conn)?);
            let end = deadline(&start, &cfg.until_hhmm)?;
            // current limits of this run (config changes apply live), for the admin page
            self.conn.execute("UPDATE night_run SET budget = ?2, until_at = ?3 WHERE id = ?1", params![run_id, cfg.budget, utc_iso(&end)])?;
            let now = self.clock.now();
            if stopping.is_none() {
                stopping = if STOP.load(Ordering::Relaxed) {
                    Some("shutdown")
                } else if now >= end {
                    Some("window_end")
                } else if s.cost_equiv >= cfg.budget {
                    Some("budget")
                } else if weekly_spend(self.conn, &now)? >= cfg.weekly_cap {
                    Some("weekly_cap")
                } else {
                    None
                };
            }
            // Launch another task if a slot is free and the expected cost of what is in flight
            // still fits into the budget.
            let reserved: f64 = in_flight.iter().map(|f| f.3).sum();
            if stopping.is_none() && s.cost_equiv + reserved < cfg.budget {
                let active = cfg.pause_when_active && self.probe.active();
                let hours_left = end.duration_since(&now).as_secs_f64() / 3600.0;
                let n_slots = slots(self.conn, &cfg, cfg.budget - s.cost_equiv - reserved, hours_left, active)?;
                if in_flight.len() < n_slots {
                    match nightly::next_task(self.conn, &cfg, &spend)? {
                        None if in_flight.is_empty() => break "done",
                        None => {} // downstream jobs may appear when the running ones finish
                        Some(task) => {
                            let jobs = task_jobs(&task);
                            let need = 2.0 * median_seconds(self.conn, task_stage(&task))? * jobs.len() as f64;
                            if now.checked_add(jiff::SignedDuration::from_secs_f64(need))? > end {
                                stopping = Some("window_end");
                            } else if active && in_flight.is_empty() {
                                // nothing running: pause until the user is done
                                let p0 = self.clock.now();
                                eprintln!("night: Claude is in use on this machine — pausing");
                                self.conn.execute("INSERT INTO night_pause (run_id, started_at) VALUES (?1, ?2)", params![run_id, utc_iso(&p0)])?;
                                let mut window_over = false;
                                while self.probe.active() && !STOP.load(Ordering::Relaxed) {
                                    if self.clock.now() >= end {
                                        window_over = true;
                                        break;
                                    }
                                    self.clock.sleep(PAUSE_POLL);
                                }
                                let p1 = self.clock.now();
                                let secs = p1.duration_since(&p0).as_secs_f64();
                                paused += secs;
                                self.conn.execute(
                                    "UPDATE night_pause SET ended_at = ?2, seconds = ?3 WHERE run_id = ?1 AND ended_at IS NULL",
                                    params![run_id, utc_iso(&p1), secs],
                                )?;
                                self.conn.execute("UPDATE night_run SET paused_seconds = ?2 WHERE id = ?1", params![run_id, paused])?;
                                eprintln!("night: pause ended after {:.0} min", secs / 60.0);
                                if window_over || self.clock.now() >= end {
                                    break "user_active";
                                }
                                continue; // re-check everything: config, window, queue
                            } else if !active {
                                // (user active with jobs in flight: start nothing, let them finish, then pause)
                                let ids: Vec<i64> = jobs.iter().map(|(id, _)| *id).collect();
                                nightly::mark_running(self.conn, &ids, run_id)?;
                                eprintln!("night: {}{}", label(&task), if in_flight.is_empty() { String::new() } else { format!("  [{} parallel]", in_flight.len() + 1) });
                                let expected = median_cost(self.conn, task_stage(&task))? * jobs.len() as f64;
                                if !self.exec.spawn(&cfg, &task, &tx) {
                                    let r = self.exec.run(self.conn, &cfg, &task);
                                    let _ = tx.send((ids[0], r));
                                }
                                in_flight.push((ids[0], ids, task, expected));
                                s.max_parallel = s.max_parallel.max(in_flight.len() as u32);
                                continue; // fill the next slot
                            }
                        }
                    }
                }
            }
            if in_flight.is_empty() {
                break stopping.unwrap_or("done");
            }
            // Wait for the next task to finish and book it.
            let (key, result) = rx.recv().context("executor channel closed")?;
            let pos = in_flight.iter().position(|f| f.0 == key).context("unknown task finished")?;
            let (_, ids, task, _) = in_flight.remove(pos);
            let jobs = task_jobs(&task);
            let stage = task_stage(&task);
            match result {
                Ok((usage, stored)) => {
                    let (ok, missing): (Vec<_>, Vec<_>) = jobs.iter().partition(|(_, item)| stored.contains(item));
                    let ok_ids: Vec<i64> = ok.iter().map(|(id, _)| *id).collect();
                    if !ok_ids.is_empty() {
                        nightly::complete(self.conn, &cfg, &ok_ids, &usage, run_id)?;
                    } else {
                        // Nothing stored: still book the usage on the night.
                        self.conn.execute(
                            "UPDATE job SET cost_equiv = COALESCE(cost_equiv, 0) + ?2 WHERE id = ?1",
                            params![ids[0], usage.cost_equiv],
                        )?;
                    }
                    for (id, item) in &missing {
                        nightly::fail(self.conn, *id, &format!("{item}: missing from the reply"), run_id)?;
                    }
                    s.calls += usage.calls;
                    s.cost_equiv += usage.cost_equiv;
                    tokens.0 += usage.input_tokens;
                    tokens.1 += usage.output_tokens;
                    if stage == "extract" { spend.extract += usage.cost_equiv } else { spend.check += usage.cost_equiv }
                    let k = ["extract", "faith", "check"].iter().position(|x| *x == stage).unwrap();
                    s.done[k] += ok_ids.len() as u32;
                    s.failed += missing.len() as u32;
                }
                Err(e) => {
                    if let Some(l) = crate::claudecli::limit_hit(&e) {
                        // not the job's fault: back to the queue; let the others finish
                        for id in &ids {
                            nightly::release(self.conn, *id)?;
                        }
                        s.limit_message = Some(l.message.clone());
                        stopping = Some("limit");
                    } else if STOP.load(Ordering::Relaxed) {
                        // Killed by the shutdown: not the job's fault.
                        for id in &ids {
                            nightly::release(self.conn, *id)?;
                        }
                        stopping.get_or_insert("shutdown");
                    } else {
                        eprintln!("night: {} failed: {e:#}", label(&task));
                        for id in &ids {
                            nightly::fail(self.conn, *id, &format!("{e:#}"), run_id)?;
                        }
                        s.failed += ids.len() as u32;
                    }
                }
            }
            self.save(&s, tokens)?;
            let total = s.done.iter().sum::<u32>() + s.failed;
            if total >= MIN_JOBS_FOR_ERROR_RATE && f64::from(s.failed) > MAX_FAILURE_RATE * f64::from(total) {
                stopping = Some("error");
            }
        };
        s.stop_reason = reason.to_string();
        self.save(&s, tokens)?;
        self.conn.execute(
            "UPDATE night_run SET ended_at = ?2, stop_reason = ?3 WHERE id = ?1",
            params![run_id, utc_iso(&self.clock.now()), reason],
        )?;
        Ok(s)
    }

    fn save(&self, s: &RunSummary, tokens: (u64, u64)) -> Result<()> {
        self.conn.execute(
            "UPDATE night_run SET calls = ?2, cost_equiv = ?3, input_tokens = ?4, output_tokens = ?5, done_extract = ?6,
               done_faith = ?7, done_check = ?8, failed = ?9, limit_message = ?10 WHERE id = ?1",
            params![
                s.run_id, s.calls, s.cost_equiv, tokens.0 as i64, tokens.1 as i64, s.done[0], s.done[1], s.done[2], s.failed,
                s.limit_message
            ],
        )?;
        Ok(())
    }
}

/// `night run --dry-run`: the tasks the runner would take tonight, with estimated cost, until the
/// budget is used up (or 500 tasks). Nothing is changed (all inside a rolled-back savepoint).
pub fn dry_run(conn: &Connection, overrides: &Overrides) -> Result<()> {
    ensure_tables(conn)?;
    let cfg = overrides.apply(Config::load(conn)?);
    let costs: Vec<(&str, f64)> =
        ["extract", "faith", "check"].iter().map(|s| Ok((*s, mean_cost(conn, s)?))).collect::<Result<_>>()?;
    let cost = |stage: &str| costs.iter().find(|(s, _)| *s == stage).unwrap().1;
    conn.execute_batch("SAVEPOINT dry")?;
    let (mut spend, mut n, mut per) = (Spend::default(), 0, std::collections::BTreeMap::<String, (u32, f64)>::new());
    let res = (|| -> Result<()> {
        while spend.extract + spend.check < cfg.budget && n < 500 {
            let Some(task) = nightly::next_task(conn, &cfg, &spend)? else { break };
            let jobs = task_jobs(&task);
            let stage = task_stage(&task);
            let c = cost(stage) * jobs.len() as f64;
            for (id, _) in &jobs {
                conn.execute("UPDATE job SET status = 'done' WHERE id = ?1", [id])?;
            }
            if stage == "extract" { spend.extract += c } else { spend.check += c }
            let prio: i64 = conn.query_row("SELECT priority FROM job WHERE id = ?1", [jobs[0].0], |r| r.get(0))?;
            let e = per.entry(format!("P{prio} {stage}")).or_default();
            e.0 += jobs.len() as u32;
            e.1 += c;
            if n < 20 {
                println!("  ≈ ${c:.3}  {}", label(&task));
            }
            n += 1;
        }
        Ok(())
    })();
    conn.execute_batch("ROLLBACK TO dry; RELEASE dry")?;
    res?;
    if n > 20 {
        println!("  … {} more tasks", n - 20);
    }
    println!("\nWould run {n} tasks, ≈ ${:.2} of the ${:.2} budget (extraction ${:.2}, faith+check ${:.2}):", spend.extract + spend.check, cfg.budget, spend.extract, spend.check);
    for (k, (jobs, c)) in per {
        println!("  {k:<12} {jobs:>6} jobs  ≈ ${c:.2}");
    }
    Ok(())
}

/// `night run`: the real thing (system clock, /proc probe, `claude -p`).
pub fn run_night(conn: &Connection, data_dir: PathBuf, overrides: Overrides) -> Result<RunSummary> {
    // A second signal more than 3 s after the first means "now" (one `timeout`/group kill can
    // deliver the same signal twice within milliseconds).
    static FIRST: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    ctrlc::set_handler(|| {
        let first = *FIRST.get_or_init(std::time::Instant::now);
        if STOP.swap(true, Ordering::Relaxed) {
            if first.elapsed() > Duration::from_secs(3) {
                std::process::exit(130);
            }
            return;
        }
        eprintln!("night: stop requested — finishing the current job");
    })
    .context("installing the signal handler")?;
    let cli_version = match crate::claudecli::version() {
        Ok(v) => Some(v),
        Err(e) => anyhow::bail!("claude CLI not usable: {e:#}"),
    };
    // Refresh the queue first (new speeches, sample top-up); cheap, no LLM calls.
    let cfg = Config::load(conn)?;
    let today = SystemClock.now().date().to_string();
    eprintln!("night: enqueue → {}", nightly::enqueue(conn, &cfg, &today)?);
    if cfg.reuse_checks {
        // fingerprints of checks made before M9 or by `claims check`, so they can be donors
        crate::reuse::backfill(conn, &cfg.pipeline())?;
    }
    let mut exec = ClaudeExecutor { data_dir };
    let scheduled = !overrides.manual
        && overrides.until.is_none()
        && overrides.budget.is_none()
        && overrides.weekly_cap.is_none()
        && overrides.pause_when_active.is_none();
    let s = Runner { conn, clock: &SystemClock, probe: &ProcProbe, exec: &mut exec, overrides, cli_version }.run()?;
    // Only plain scheduled runs calibrate; manual runs with overrides say nothing about capacity.
    if scheduled {
        let c = apply_calibration(conn, &s)?;
        if let Some(r) = c.reason {
            eprintln!("night: calibration: {r}");
        }
    }
    eprintln!(
        "night: stopped ({}{}) — {} calls, ≈ ${:.2}, done extract/faith/check {}/{}/{}, failed {}",
        s.stop_reason,
        s.limit_message.as_deref().map(|m| format!(": {m}")).unwrap_or_default(),
        s.calls, s.cost_equiv, s.done[0], s.done[1], s.done[2], s.failed
    );
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    struct FakeClock(RefCell<jiff::ZonedDateTime>);
    impl FakeClock {
        fn at(s: &str) -> Rc<FakeClock> {
            Rc::new(FakeClock(RefCell::new(s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap())))
        }
        fn advance(&self, secs: f64) {
            let t = self.0.borrow().checked_add(jiff::SignedDuration::from_secs_f64(secs)).unwrap();
            *self.0.borrow_mut() = t;
        }
    }
    impl Clock for Rc<FakeClock> {
        fn now(&self) -> jiff::ZonedDateTime {
            self.0.borrow().clone()
        }
        fn sleep(&self, d: Duration) {
            self.advance(d.as_secs_f64());
        }
    }

    /// Active while `from` ≤ clock < `until` (until None = never active).
    struct FakeProbe {
        clock: Rc<FakeClock>,
        from: Option<jiff::ZonedDateTime>,
        until: Option<jiff::ZonedDateTime>,
        checks: Cell<u32>,
    }
    impl ActiveProbe for FakeProbe {
        fn active(&self) -> bool {
            self.checks.set(self.checks.get() + 1);
            let now = self.clock.now();
            self.from.as_ref().is_none_or(|f| now >= *f) && self.until.as_ref().is_some_and(|u| now < *u)
        }
    }
    fn probe(clock: &Rc<FakeClock>, from: Option<&str>, until: Option<&str>) -> FakeProbe {
        FakeProbe { clock: clock.clone(), from: from.map(|f| FakeClock::at(f).now()), until: until.map(|u| FakeClock::at(u).now()), checks: Cell::new(0) }
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Ok,
        Limit,
        Error,
        Missing,
    }

    /// Takes `secs` per call and costs `cost`; mode per call index (last mode repeats).
    struct FakeExec {
        clock: Rc<FakeClock>,
        secs: f64,
        cost: f64,
        modes: Vec<Mode>,
        calls: u32,
    }
    impl Executor for FakeExec {
        fn run(&mut self, _conn: &Connection, _cfg: &Config, task: &Task) -> Result<(JobUsage, Vec<String>)> {
            let mode = *self.modes.get(self.calls as usize).or(self.modes.last()).unwrap();
            self.calls += 1;
            self.clock.advance(self.secs);
            let usage = JobUsage { cost_equiv: self.cost, seconds: self.secs, input_tokens: 100, output_tokens: 10, calls: 1, model_ids: "m".into() };
            match mode {
                Mode::Ok => Ok((usage, task_jobs(task).into_iter().map(|(_, i)| i).collect())),
                Mode::Missing => Ok((usage, vec![])),
                Mode::Error => anyhow::bail!("boom"),
                Mode::Limit => Err(crate::claudecli::LimitHit { message: "You've hit your 5-hour limit · resets 3am (UTC)".into(), reset: Some("3am (UTC)".into()) }.into()),
            }
        }
    }

    fn db(n_checks: usize) -> Connection {
        let c = Connection::open_in_memory().unwrap();
        ensure_tables(&c).unwrap();
        let cfg = Config::load(&c).unwrap();
        for i in 0..n_checks {
            nightly::add_job(&c, "check", &format!("s{i}#0"), 3, &cfg.v_check()).unwrap();
        }
        c
    }

    fn exec(clock: &Rc<FakeClock>, secs: f64, cost: f64, modes: Vec<Mode>) -> FakeExec {
        FakeExec { clock: clock.clone(), secs, cost, modes, calls: 0 }
    }

    fn run(c: &Connection, clock: &Rc<FakeClock>, probe: &FakeProbe, ex: &mut FakeExec, o: Overrides) -> RunSummary {
        Runner { conn: c, clock, probe, exec: ex, overrides: o, cli_version: Some("9.9.9".into()) }.run().unwrap()
    }

    fn idle(clock: &Rc<FakeClock>) -> FakeProbe {
        probe(clock, None, None)
    }

    fn status_counts(c: &Connection) -> Vec<(String, i64, i64)> {
        c.prepare("SELECT status, attempts, COUNT(*) FROM job GROUP BY 1, 2 ORDER BY 1, 2").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    #[test]
    fn parse_stat_handles_spaces_and_parens() {
        assert_eq!(parse_stat("123 (claude) S 77 123 123 0"), Some(("claude", 77)));
        assert_eq!(parse_stat("9 (a (b) c) R 1 9 9"), Some(("a (b) c", 1)));
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn descendants_are_excluded() {
        let parent: std::collections::HashMap<u32, u32> = [(10, 1), (20, 10), (30, 20), (40, 1)].into();
        assert!(descends_from(30, 10, &parent));
        assert!(!descends_from(40, 10, &parent));
        // A real scan never reports this test process's own children; it just must not panic.
        let _ = foreign_claude_pids(std::process::id());
    }

    #[test]
    fn window_start_handles_midnight() {
        let at = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(window_start(&at("2026-12-01T01:00"), "01:00", "10:00").unwrap(), Some(at("2026-12-01T01:00")));
        assert_eq!(window_start(&at("2026-12-01T09:59"), "01:00", "10:00").unwrap(), Some(at("2026-12-01T01:00")));
        assert_eq!(window_start(&at("2026-12-01T10:00"), "01:00", "10:00").unwrap(), None);
        assert_eq!(window_start(&at("2026-12-01T00:30"), "01:00", "10:00").unwrap(), None);
        // 22:00–06:00
        assert_eq!(window_start(&at("2026-12-01T23:00"), "22:00", "06:00").unwrap(), Some(at("2026-12-01T22:00")));
        assert_eq!(window_start(&at("2026-12-02T05:00"), "22:00", "06:00").unwrap(), Some(at("2026-12-01T22:00")));
        assert_eq!(window_start(&at("2026-12-02T12:00"), "22:00", "06:00").unwrap(), None);
    }

    #[test]
    fn scheduled_starts_once_per_window_and_never_beside_a_live_runner() {
        let c = db(1);
        let at = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap();
        let skip = |t: &str| scheduled_skip(&c, &at(t)).unwrap();
        assert!(skip("2026-12-01T00:30").unwrap().starts_with("outside"));
        assert_eq!(skip("2026-12-01T01:05"), None);
        // a manual run before the window does not use it up; a scheduled run inside does
        c.execute("INSERT INTO night_run(started_at, ended_at, manual) VALUES ('2026-12-01T00:10:00Z', '2026-12-01T00:20:00Z', 1)", []).unwrap();
        assert_eq!(skip("2026-12-01T01:05"), None);
        c.execute("INSERT INTO night_run(started_at, ended_at, manual) VALUES ('2026-12-01T01:00:00Z', '2026-12-01T02:00:00Z', 0)", []).unwrap();
        assert!(skip("2026-12-01T03:00").unwrap().contains("already"));
        assert_eq!(skip("2026-12-02T01:00"), None); // next night
        // an open run with a live runner process blocks; a dead pid does not
        let me = std::process::id() as i64; // the test binary is not "btvocab night run"
        c.execute("INSERT INTO night_run(started_at, pid) VALUES ('2026-12-02T00:59:00Z', ?1)", [me]).unwrap();
        assert!(!runner_alive(me));
        assert_eq!(active_run(&c).unwrap(), None);
        c.execute("UPDATE night_config SET frozen = 1", []).unwrap();
        assert_eq!(skip("2026-12-02T01:00").as_deref(), Some("frozen"));
    }

    #[test]
    fn deadline_today_or_tomorrow() {
        let at = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(deadline(&at("2026-12-01T01:00"), "10:00").unwrap(), at("2026-12-01T10:00"));
        assert_eq!(deadline(&at("2026-12-01T11:00"), "10:00").unwrap(), at("2026-12-02T10:00"));
        assert!(deadline(&at("2026-12-01T01:00"), "10").is_err());
    }

    #[test]
    fn stops_when_queue_empty() {
        let c = db(3);
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.done, s.calls), ("done", [0, 0, 3], 3));
        let (reason, cost, n): (String, f64, i64) =
            c.query_row("SELECT stop_reason, cost_equiv, done_check FROM night_run WHERE id = ?1", [s.run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!((reason.as_str(), n), ("done", 3));
        assert!((cost - 0.15).abs() < 1e-9);
    }

    #[test]
    fn stops_at_budget() {
        let c = db(100);
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 60.0, 1.0, vec![Mode::Ok]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides { budget: Some(3.5), ..Default::default() });
        assert_eq!((s.stop_reason.as_str(), s.done[2]), ("budget", 4)); // 4th job brings spend to 4 ≥ 3.5
    }

    #[test]
    fn stops_at_window_end_without_starting_a_job_that_cannot_finish() {
        let c = db(100);
        let clock = FakeClock::at("2026-12-01T09:50");
        // Default check estimate 90 s → needs 180 s free; each job takes 100 s.
        let mut ex = exec(&clock, 100.0, 0.01, vec![Mode::Ok]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        assert_eq!(s.stop_reason, "window_end");
        assert!(clock.now() <= deadline(&FakeClock::at("2026-12-01T09:50").now(), "10:00").unwrap());
        assert_eq!(s.done[2], 5); // 09:50 + 5×100 s = 09:58:20; next needs 180 s → stop
    }

    #[test]
    fn weekly_cap_counts_earlier_nights() {
        let c = db(100);
        c.execute("INSERT INTO night_run (started_at, cost_equiv) VALUES ('2026-11-28T01:00:00Z', 9.5)", []).unwrap();
        c.execute("INSERT INTO night_run (started_at, cost_equiv) VALUES ('2026-11-20T01:00:00Z', 50)", []).unwrap(); // older than 7 days
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 60.0, 1.0, vec![Mode::Ok]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides { weekly_cap: Some(12.0), ..Default::default() });
        assert_eq!((s.stop_reason.as_str(), s.done[2]), ("weekly_cap", 3)); // 9.5 + 3 ≥ 12
    }

    #[test]
    fn limit_hit_releases_job_without_counting_an_attempt() {
        let c = db(5);
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok, Mode::Limit]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        assert_eq!(s.stop_reason, "limit");
        assert!(s.limit_message.as_deref().unwrap().contains("5-hour limit"));
        assert_eq!(status_counts(&c), vec![("done".into(), 0, 1), ("pending".into(), 0, 4)]);
        let msg: String = c.query_row("SELECT limit_message FROM night_run", [], |r| r.get(0)).unwrap();
        assert!(msg.contains("resets 3am"));
    }

    #[test]
    fn failures_retry_then_error_stop() {
        let c = db(20);
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 30.0, 0.01, vec![Mode::Error]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.failed), ("error", 10));
        // Each failure counts one attempt; nothing reached 'failed' after a single attempt.
        let attempts: i64 = c.query_row("SELECT SUM(attempts) FROM job", [], |r| r.get(0)).unwrap();
        assert_eq!(attempts, 10);
    }

    #[test]
    fn missing_result_is_a_failed_attempt() {
        let c = db(1);
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 30.0, 0.02, vec![Mode::Missing]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        // 3 attempts, then the job is 'failed' and the queue is empty.
        assert_eq!((s.stop_reason.as_str(), s.failed, s.calls), ("done", 3, 3));
        assert_eq!(status_counts(&c), vec![("failed".into(), 3, 1)]);
        assert!((s.cost_equiv - 0.06).abs() < 1e-9);
    }

    #[test]
    fn pauses_while_user_active_then_resumes() {
        let c = db(2);
        let clock = FakeClock::at("2026-12-01T01:00");
        let probe = probe(&clock, None, Some("2026-12-01T01:12"));
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &probe, &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.done[2]), ("done", 2));
        let (secs, ended): (f64, Option<String>) = c.query_row("SELECT seconds, ended_at FROM night_pause", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(secs, 900.0); // three 5-minute polls: 01:05, 01:10, 01:15 ≥ 01:12
        assert!(ended.is_some());
        let paused: f64 = c.query_row("SELECT paused_seconds FROM night_run", [], |r| r.get(0)).unwrap();
        assert_eq!(paused, 900.0);
    }

    #[test]
    fn active_user_never_interrupts_a_running_job() {
        // User becomes active at 01:00:30, during the first job (01:00:00–01:01:00), until 01:10.
        let c = db(2);
        let clock = FakeClock::at("2026-12-01T01:00");
        let probe = probe(&clock, Some("2026-12-01T01:00:30"), Some("2026-12-01T01:10"));
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &probe, &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.done[2], s.failed), ("done", 2, 0));
        // The first job finished normally; the pause came only after it (01:01 → 01:11).
        let (n, secs): (i64, f64) = c.query_row("SELECT COUNT(*), SUM(seconds) FROM night_pause", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((n, secs), (1, 600.0));
    }

    #[test]
    fn user_active_until_window_end() {
        let c = db(2);
        let clock = FakeClock::at("2026-12-01T09:00");
        let probe = probe(&clock, None, Some("2026-12-01T12:00"));
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &probe, &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.calls), ("user_active", 0));
        assert_eq!(status_counts(&c), vec![("pending".into(), 0, 2)]);
    }

    #[test]
    fn pause_disabled_ignores_activity() {
        let c = db(2);
        nightly::set(&c, "pause_when_active", "0", "test").unwrap();
        let clock = FakeClock::at("2026-12-01T01:00");
        let probe = probe(&clock, None, Some("2026-12-01T12:00"));
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &probe, &mut ex, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.done[2]), ("done", 2));
    }

    #[test]
    fn config_change_applies_from_next_job() {
        let c = db(10);
        let clock = FakeClock::at("2026-12-01T01:00");
        struct Lower<'a>(FakeExec, &'a Connection);
        impl Executor for Lower<'_> {
            fn run(&mut self, conn: &Connection, cfg: &Config, task: &Task) -> Result<(JobUsage, Vec<String>)> {
                if self.0.calls == 1 {
                    nightly::set(self.1, "budget", "2", "test").unwrap();
                }
                self.0.run(conn, cfg, task)
            }
        }
        let mut ex = Lower(exec(&clock, 60.0, 1.0, vec![Mode::Ok]), &c);
        let probe = idle(&clock);
        let s = Runner { conn: &c, clock: &clock, probe: &probe, exec: &mut ex, overrides: Overrides::default(), cli_version: None }.run().unwrap();
        assert_eq!((s.stop_reason.as_str(), s.done[2]), ("budget", 2));
    }

    /// Runs every task in a thread (20 ms) like ClaudeExecutor; `limit_on` = the n-th task
    /// (0-based) hits the usage limit.
    struct ThreadExec {
        cost: f64,
        started: u32,
        limit_on: Option<u32>,
    }
    impl Executor for ThreadExec {
        fn run(&mut self, _: &Connection, _: &Config, _: &Task) -> TaskResult {
            unreachable!("ThreadExec always spawns")
        }
        fn spawn(&mut self, _cfg: &Config, task: &Task, tx: &std::sync::mpsc::Sender<Finished>) -> bool {
            let (task, tx, cost) = (task.clone(), tx.clone(), self.cost);
            let limit = self.limit_on == Some(self.started);
            self.started += 1;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(if limit { 5 } else { 40 }));
                let jobs = task_jobs(&task);
                let r = if limit {
                    Err(crate::claudecli::LimitHit { message: "You've hit your 5-hour limit".into(), reset: None }.into())
                } else {
                    let u = JobUsage { cost_equiv: cost, seconds: 40.0, input_tokens: 1, output_tokens: 1, calls: 1, model_ids: "m".into() };
                    Ok((u, jobs.iter().map(|(_, i)| i.clone()).collect()))
                };
                let _ = tx.send((jobs[0].0, r));
            });
            true
        }
    }

    fn run_threads(c: &Connection, ex: &mut ThreadExec, o: Overrides) -> RunSummary {
        let clock = FakeClock::at("2026-12-01T01:00");
        let probe = idle(&clock);
        Runner { conn: c, clock: &clock, probe: &probe, exec: ex, overrides: o, cli_version: None }.run().unwrap()
    }

    #[test]
    fn two_slots_run_in_parallel() {
        let c = db(6);
        nightly::set(&c, "jobs", "2", "test").unwrap();
        let s = run_threads(&c, &mut ThreadExec { cost: 0.1, started: 0, limit_on: None }, Overrides::default());
        assert_eq!((s.stop_reason.as_str(), s.done[2], s.max_parallel), ("done", 6, 2));
        assert!((s.cost_equiv - 0.6).abs() < 1e-9);
        // one slot: never more than one at a time
        let c = db(3);
        let s = run_threads(&c, &mut ThreadExec { cost: 0.1, started: 0, limit_on: None }, Overrides::default());
        assert_eq!((s.done[2], s.max_parallel), (3, 1));
    }

    #[test]
    fn parallel_budget_counts_jobs_in_flight() {
        let c = db(20);
        nightly::set(&c, "jobs", "2", "test").unwrap();
        // the median cost (1.0) of done jobs is reserved for each job in flight
        for i in 0..5 {
            c.execute("INSERT INTO job(stage, item, priority, version, status, updated_at, seconds, cost_equiv) VALUES ('check', ?1, 3, 'old', 'done', 't', 40, 1.0)", [format!("h{i}")]).unwrap();
        }
        let s = run_threads(&c, &mut ThreadExec { cost: 1.0, started: 0, limit_on: None }, Overrides { budget: Some(3.5), ..Default::default() });
        // 3 finished = 3.0; a 4th would reserve 1.0 more → 4.0 > 3.5, so no overshoot beyond one job
        assert_eq!(s.stop_reason, "budget");
        assert!(s.cost_equiv <= 4.0 + 1e-9 && s.done[2] >= 3, "{s:?}");
    }

    #[test]
    fn parallel_limit_releases_and_lets_the_other_finish() {
        let c = db(6);
        nightly::set(&c, "jobs", "2", "test").unwrap();
        let s = run_threads(&c, &mut ThreadExec { cost: 0.1, started: 0, limit_on: Some(1) }, Overrides::default());
        assert_eq!(s.stop_reason, "limit");
        assert_eq!(s.done[2], 1); // the job running beside the limit hit finished and was booked
        let (pending, attempts): (i64, i64) =
            c.query_row("SELECT COUNT(*), COALESCE(SUM(attempts), 0) FROM job WHERE status = 'pending'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((pending, attempts), (5, 0)); // released without counting an attempt
        assert_eq!(c.query_row("SELECT COUNT(*) FROM job WHERE status = 'running'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn auto_slots_when_budget_outlasts_one_slot() {
        let c = db(0);
        for i in 0..10 {
            // $0.10 per 60 s → $6 per slot-hour
            c.execute("INSERT INTO job(stage, item, priority, version, status, updated_at, seconds, cost_equiv) VALUES ('check', ?1, 3, 'v', 'done', 't', 60, 0.1)", [format!("h{i}")]).unwrap();
        }
        let mut cfg = Config::load(&c).unwrap();
        cfg.jobs = "auto".into();
        assert_eq!(slots(&c, &cfg, 20.0, 2.0, false).unwrap(), 2); // $20 needs 3.3 h at one slot, 2 h left
        assert_eq!(slots(&c, &cfg, 10.0, 2.0, false).unwrap(), 1); // $10 fits into 1.7 h
        assert_eq!(slots(&c, &cfg, 20.0, 2.0, true).unwrap(), 1); // user active
        cfg.jobs = "2".into();
        assert_eq!(slots(&c, &cfg, 0.0, 0.0, false).unwrap(), 2);
    }

    fn summary(stop: &str, cost: f64) -> RunSummary {
        RunSummary { run_id: 1, stop_reason: stop.into(), calls: 1, cost_equiv: cost, done: [0; 3], failed: 0, limit_message: None, max_parallel: 0 }
    }

    #[test]
    fn calibration_rules() {
        let c = db(0);
        let mut cfg = Config::load(&c).unwrap(); // budget 10, weekly 60, ceiling 150
        let up = calibrate(&cfg, 0, &summary("budget", 10.1));
        assert_eq!((up.budget, up.weekly_cap, up.hold), (15.0, 90.0, 0));
        // Ceiling caps the weekly limit.
        cfg.weekly_cap = 120.0;
        assert_eq!(calibrate(&cfg, 0, &summary("budget", 10.0)).weekly_cap, 150.0);
        cfg.weekly_cap = 60.0;
        // Limit hit: 75 % of the night's spend, weekly scaled alike, hold 3.
        let down = calibrate(&cfg, 0, &summary("limit", 8.0));
        assert_eq!((down.budget, down.weekly_cap, down.hold), (6.0, 36.0, 3));
        // During the hold, a budget stop doesn't raise; hold counts down.
        let held = calibrate(&cfg, 3, &summary("budget", 10.0));
        assert_eq!((held.budget, held.hold, held.reason.is_none()), (10.0, 2, true));
        // Other stops change nothing.
        for stop in ["window_end", "done", "user_active", "weekly_cap", "shutdown", "error"] {
            assert!(calibrate(&cfg, 0, &summary(stop, 3.0)).reason.is_none(), "{stop}");
        }
        // Frozen: nothing changes, not even the hold.
        cfg.frozen = true;
        assert_eq!(calibrate(&cfg, 2, &summary("limit", 8.0)), Calibration { budget: 10.0, weekly_cap: 60.0, hold: 2, reason: None });
    }

    #[test]
    fn calibration_is_stored_and_logged() {
        let c = db(0);
        let r = apply_calibration(&c, &summary("limit", 4.0)).unwrap();
        assert_eq!(r.budget, 3.0);
        let cfg = Config::load(&c).unwrap();
        let hold: i64 = c.query_row("SELECT calib_hold FROM night_config", [], |r| r.get(0)).unwrap();
        assert_eq!((cfg.budget, cfg.weekly_cap, hold), (3.0, 18.0, 3));
        let n: i64 = c.query_row("SELECT COUNT(*) FROM night_config_log WHERE reason LIKE 'usage limit%'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn system_clock_uses_night_tz() {
        assert_eq!(SystemClock.now().time_zone().iana_name(), Some(night_tz().as_str()));
    }

    #[test]
    fn stale_running_jobs_are_recovered() {
        let c = db(2);
        c.execute("UPDATE job SET status = 'running'", []).unwrap();
        let clock = FakeClock::at("2026-12-01T01:00");
        let mut ex = exec(&clock, 60.0, 0.05, vec![Mode::Ok]);
        let s = run(&c, &clock, &idle(&clock), &mut ex, Overrides::default());
        assert_eq!(s.done[2], 2);
    }
}

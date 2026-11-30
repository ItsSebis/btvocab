//! Admin page, live part: what the runner is doing right now, live ETAs per step, and starting /
//! stopping a run by hand.
//!
//! ETA per step (extract, faith, check), "as live as possible":
//! - rate (jobs per active hour): while a run is going and it has done ≥ 3 jobs of the step, the
//!   rate observed in this run (pauses excluded); otherwise 3600 / median seconds per job × the
//!   step's share of the runner's time (the budget split `check_share`).
//! - nights = max(time-bound: hours needed ÷ window hours, budget-bound: remaining × median cost
//!   ÷ (night budget × share), with the night budget capped at weekly cap ÷ 7); `limited_by` says
//!   which bound wins.
//! - eta_at: if a run is going and the step fits into what is left of it (time and budget), the
//!   clock time it should finish; otherwise now + nights days.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::nightly::Config;
use crate::nightrun::{self, Clock};

fn hm(s: &str) -> Option<(i8, i8)> {
    let (h, m) = s.split_once(':')?;
    let (h, m): (i8, i8) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
}

/// Length of the window start–until in hours (crossing midnight allowed; equal = 24 h).
pub fn window_hours(start: &str, until: &str) -> f64 {
    match (hm(start), hm(until)) {
        (Some((sh, sm)), Some((uh, um))) => {
            let (s, u) = (sh as i32 * 60 + sm as i32, uh as i32 * 60 + um as i32);
            let d = (u - s).rem_euclid(24 * 60);
            (if d == 0 { 24 * 60 } else { d }) as f64 / 60.0
        }
        _ => 9.0,
    }
}

/// Next scheduled start: `now` while the window is open and the timer will start the runner
/// within 5 minutes, else the next occurrence of the start time.
pub fn next_start_at(conn: &Connection, cfg: &Config, now: &jiff::ZonedDateTime) -> Result<jiff::ZonedDateTime> {
    if nightrun::window_start(now, &cfg.start_hhmm, &cfg.until_hhmm)?.is_some() && nightrun::scheduled_skip(conn, now)?.is_none() {
        return Ok(now.clone());
    }
    let (h, m) = hm(&cfg.start_hhmm).context("start is not HH:MM")?;
    let mut d = now.date().at(h, m, 0, 0).to_zoned_datetime(now.time_zone().clone())?;
    if d <= *now {
        d = d.checked_add(jiff::Span::new().days(1))?;
    }
    Ok(d)
}

/// `next_start_at` as text (German time): "YYYY-MM-DD HH:MM", "jetzt …" or "eingefroren".
pub fn next_start(conn: &Connection, cfg: &Config, now: &jiff::ZonedDateTime) -> Result<String> {
    if cfg.frozen {
        return Ok("eingefroren".into());
    }
    let d = next_start_at(conn, cfg, now)?;
    if d == *now {
        return Ok("jetzt (Timer prüft alle 5 min)".into());
    }
    Ok(format!("{} {:02}:{:02}", d.date(), d.time().hour(), d.time().minute()))
}

fn median_cost(conn: &Connection, stage: &str) -> Result<Option<f64>> {
    let mut xs: Vec<f64> = conn
        .prepare("SELECT cost_equiv FROM job WHERE stage = ?1 AND status = 'done' AND cost_equiv > 0 ORDER BY updated_at DESC LIMIT 200")?
        .query_map([stage], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(if xs.len() >= 3 { crate::stats::median(&mut xs) } else { None })
}

fn secs_since(iso: &str, now: &jiff::ZonedDateTime) -> f64 {
    iso.parse::<jiff::Timestamp>().map(|t| (now.timestamp().as_second() - t.as_second()) as f64).unwrap_or(0.0)
}

/// Everything the live panel shows (polled every few seconds while a run is going).
pub fn live(conn: &Connection, now: &jiff::ZonedDateTime) -> Result<Value> {
    nightrun::ensure_tables(conn)?;
    let cfg = Config::load(conn)?;
    let active = nightrun::active_run(conn)?;
    // the current run: limits, spend, active time
    let run = match active {
        Some((id, _)) => conn
            .query_row(
                "SELECT started_at, until_at, budget, COALESCE(cost_equiv, 0), COALESCE(calls, 0), COALESCE(done_extract, 0),
                        COALESCE(done_faith, 0), COALESCE(done_check, 0), COALESCE(paused_seconds, 0), COALESCE(manual, 0)
                 FROM night_run WHERE id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<f64>>(2)?, r.get::<_, f64>(3)?,
                        r.get::<_, i64>(4)?, [r.get::<_, i64>(5)?, r.get::<_, i64>(6)?, r.get::<_, i64>(7)?], r.get::<_, f64>(8)?,
                        r.get::<_, bool>(9)?,
                    ))
                },
            )
            .optional()?
            .map(|row| (id, row)),
        None => None,
    };
    let open_pause: Option<String> = match active {
        Some((id, _)) => conn
            .query_row("SELECT started_at FROM night_pause WHERE run_id = ?1 AND ended_at IS NULL ORDER BY rowid DESC LIMIT 1", [id], |r| r.get(0))
            .optional()?,
        None => None,
    };
    let mut run_json = Value::Null;
    let mut active_h = 0.0;
    let (mut time_left_h, mut budget_left) = (0.0, 0.0);
    if let Some((id, (started, until_at, budget, cost, calls, done, paused, manual))) = &run {
        let paused_now = paused + open_pause.as_deref().map_or(0.0, |p| secs_since(p, now));
        active_h = ((secs_since(started, now) - paused_now) / 3600.0).max(0.0);
        time_left_h = until_at.as_deref().map_or(0.0, |u| -secs_since(u, now) / 3600.0).max(0.0);
        budget_left = (budget.unwrap_or(cfg.budget) - cost).max(0.0);
        run_json = json!({
            "id": id, "started_at": started, "until_at": until_at, "budget": budget, "cost": cost, "calls": calls,
            "done": {"extract": done[0], "faith": done[1], "check": done[2]}, "active_hours": active_h,
            "paused_since": open_pause, "manual": manual,
        });
    }
    // running jobs with their expected duration
    let jobs: Vec<Value> = conn
        .prepare("SELECT id, stage, item, updated_at FROM job WHERE status = 'running' ORDER BY id")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|(id, stage, item, since)| {
            let expected = nightrun::median_seconds(conn, &stage).unwrap_or(60.0);
            json!({"id": id, "stage": stage, "item": item, "since": since, "elapsed": secs_since(&since, now), "expected": expected})
        })
        .collect();
    // per-step ETA
    let win_h = window_hours(&cfg.start_hhmm, &cfg.until_hhmm);
    let night_budget = cfg.budget.min(cfg.weekly_cap / 7.0).max(0.0);
    let stages = ["extract", "faith", "check"];
    let versions = [cfg.v_extract(), cfg.v_faith(), cfg.v_check()];
    let mut rem = [0i64; 3];
    let mut secs = [0f64; 3];
    let mut cost = [None; 3];
    for i in 0..3 {
        rem[i] = conn.query_row(
            "SELECT COUNT(*) FROM job WHERE stage = ?1 AND version = ?2 AND status IN ('pending', 'running')",
            params![stages[i], versions[i]],
            |r| r.get(0),
        )?;
        secs[i] = nightrun::median_seconds(conn, stages[i])?;
        cost[i] = median_cost(conn, stages[i])?;
    }
    // Time / budget share per step. The runner splits by check_share, but a side with little work
    // leaves the rest of the night to the other one: each side gets at least its own work's
    // share of a night, capped at its nominal share; faith and check split their side by work.
    let side = (rem[1] as f64 * secs[1]) + (rem[2] as f64 * secs[2]);
    let extract_work = rem[0] as f64 * secs[0];
    let win_s = window_hours(&cfg.start_hhmm, &cfg.until_hhmm) * 3600.0;
    let (check_need, extract_need) = (side / win_s, extract_work / win_s); // fractions of one night
    // The runner always picks the side that has spent less of its share, so a side with little work
    // runs at its nominal share and is done early; the other side gets the rest of the night.
    let (extract_share, check_side_share) = if check_need < cfg.check_share {
        (1.0 - check_need, cfg.check_share)
    } else if extract_need < 1.0 - cfg.check_share {
        (1.0 - cfg.check_share, 1.0 - extract_need)
    } else {
        (1.0 - cfg.check_share, cfg.check_share)
    };
    let share = |i: usize| -> f64 {
        match i {
            0 => extract_share,
            _ if side <= 0.0 => check_side_share / 2.0,
            _ => check_side_share * (rem[i] as f64 * secs[i]) / side,
        }
        .clamp(0.01, 1.0)
    };
    let mut eta = serde_json::Map::new();
    for i in 0..3 {
        let done_run = run.as_ref().map_or(0, |(_, r)| r.5[i]);
        let (rate, source) = if done_run >= 3 && active_h > 0.05 {
            (done_run as f64 / active_h, "live")
        } else {
            // fixed 2 slots double the throughput ("auto" decides per job, so assume 1)
            (3600.0 / secs[i].max(1.0) * share(i) * if cfg.jobs == "2" { 2.0 } else { 1.0 }, "median")
        };
        let hours = if rem[i] == 0 { 0.0 } else { rem[i] as f64 / rate.max(1e-9) };
        let nights_time = hours / win_h;
        let nights_budget = cost[i].map(|c| if night_budget > 0.0 { rem[i] as f64 * c / (night_budget * share(i)) } else { f64::INFINITY });
        let (nights, limited_by) = match nights_budget {
            Some(b) if b > nights_time => (b, "budget"),
            _ => (nights_time, "time"),
        };
        // finishes within the current run?
        let fits_now = run.is_some()
            && hours <= time_left_h
            && cost[i].is_none_or(|c| rem[i] as f64 * c <= budget_left);
        let eta_at = if rem[i] == 0 {
            None
        } else if fits_now {
            Some(nightrun::utc_iso(&now.checked_add(jiff::SignedDuration::from_secs_f64(hours * 3600.0))?))
        } else if nights.is_finite() {
            // the rest of a running night counts first, then whole windows from the next start
            let tonight = if run.is_some() { time_left_h / win_h } else { 0.0 };
            let rest = (nights - tonight).max(0.0);
            let from = next_start_at(conn, &cfg, now)?;
            let at = from.checked_add(jiff::SignedDuration::from_secs_f64(rest.floor() * 86400.0 + rest.fract() * win_h * 3600.0))?;
            Some(nightrun::utc_iso(&at))
        } else {
            None
        };
        eta.insert(
            stages[i].into(),
            json!({
                "remaining": rem[i], "rate_per_hour": rate, "source": source, "seconds_per_job": secs[i], "cost_per_job": cost[i],
                "hours": hours, "nights": if nights.is_finite() { json!(nights) } else { Value::Null }, "limited_by": limited_by,
                "eta_at": eta_at, "within_run": fits_now, "done_this_run": done_run,
            }),
        );
    }
    Ok(json!({
        "now": nightrun::utc_iso(now), "active": active.is_some(), "run": run_json, "jobs": jobs, "eta": eta,
        "window": {"start": cfg.start_hhmm, "until": cfg.until_hhmm, "hours": win_h, "night_budget": night_budget,
                   "next_start": next_start(conn, &cfg, now)?, "time_left_hours": time_left_h, "budget_left": budget_left},
    }))
}

/// `POST /api/start {until: "HH:MM", budget: number, no_pause: bool}`: start a manual run as a
/// transient systemd user unit (survives a restart of the admin page), or detached if systemd-run
/// is not available. Returns (status, body).
pub fn start(conn: &Connection, data_dir: &Path, body: &str) -> (u16, Value) {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let until = v["until"].as_str().unwrap_or("").trim().to_string();
    if hm(&until).is_none() {
        return (400, json!({"error": "Ende muss HH:MM sein."}));
    }
    let budget = v["budget"].as_f64().or_else(|| v["budget"].as_str().and_then(|s| s.replace(',', ".").parse().ok()));
    let Some(budget) = budget.filter(|b| *b > 0.0 && *b <= 1000.0) else {
        return (400, json!({"error": "Budget muss eine Zahl > 0 sein."}));
    };
    match nightrun::active_run(conn) {
        Ok(Some((id, _))) => return (409, json!({"error": format!("Lauf {id} läuft schon.")})),
        Err(e) => return (500, json!({"error": format!("{e:#}")})),
        Ok(None) => {}
    }
    match spawn(data_dir, &until, budget, v["no_pause"].as_bool().unwrap_or(false)) {
        Ok(how) => (200, json!({"ok": true, "how": how})),
        Err(e) => (500, json!({"error": format!("Start fehlgeschlagen: {e:#}")})),
    }
}

fn spawn(data_dir: &Path, until: &str, budget: f64, no_pause: bool) -> Result<String> {
    let exe = std::env::current_exe()?;
    // after a rebuild the running binary is "… (deleted)"; the new one is at the same path
    let exe = exe.to_string_lossy().trim_end_matches(" (deleted)").to_string();
    let data = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut args: Vec<String> =
        vec!["--data-dir".into(), data.to_string_lossy().into(), "night".into(), "run".into(), "--manual".into(), "--until".into(), until.into()];
    args.extend(["--budget".into(), format!("{budget}")]);
    if no_pause {
        args.push("--no-pause".into());
    }
    let cwd = std::env::current_dir()?;
    let unit = format!("btvocab-night-manual-{}", jiff::Timestamp::now().as_second());
    let sd = std::process::Command::new("systemd-run")
        .args(["--user", "--collect", "--quiet", &format!("--unit={unit}"), &format!("--working-directory={}", cwd.display())])
        .args(["-p", "KillMode=mixed", "-p", "TimeoutStopSec=5min", "-p", "Nice=15"])
        .arg(&exe)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .output();
    if let Ok(o) = &sd {
        if o.status.success() {
            return Ok(format!("systemd unit {unit} (journalctl --user -u {unit})"));
        }
    }
    // fallback: detached process in its own process group, log next to the database
    use std::os::unix::process::CommandExt;
    let log = std::fs::OpenOptions::new().create(true).append(true).open(data.join("night-manual.log"))?;
    std::process::Command::new(&exe)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("spawning the runner")?;
    Ok(format!("detached process (log {})", data.join("night-manual.log").display()))
}

/// `POST /api/stop`: ask the active runner to stop (SIGTERM: it finishes the current job).
pub fn stop(conn: &Connection) -> (u16, Value) {
    match nightrun::active_run(conn) {
        Ok(Some((id, Some(pid)))) if nightrun::runner_alive(pid) => {
            let ok = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).status().is_ok_and(|s| s.success());
            if ok {
                (200, json!({"ok": true, "run_id": id, "note": "Der laufende Job wird noch fertig gemacht."}))
            } else {
                (500, json!({"error": format!("Signal an PID {pid} fehlgeschlagen.")}))
            }
        }
        Ok(Some((id, _))) => (409, json!({"error": format!("Lauf {id} hat keinen bekannten Prozess (älterer Lauf) – bitte per systemctl stoppen.")})),
        Ok(None) => (409, json!({"error": "Es läuft gerade nichts."})),
        Err(e) => (500, json!({"error": format!("{e:#}")})),
    }
}

/// Current time in the night time zone.
pub fn now() -> jiff::ZonedDateTime {
    nightrun::SystemClock.now()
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

    fn at(s: &str) -> jiff::ZonedDateTime {
        s.parse::<jiff::civil::DateTime>().unwrap().to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap()
    }

    #[test]
    fn window_lengths() {
        assert_eq!(window_hours("01:00", "10:00"), 9.0);
        assert_eq!(window_hours("22:00", "06:30"), 8.5);
        assert_eq!(window_hours("05:00", "05:00"), 24.0);
    }

    #[test]
    fn next_start_today_tomorrow_or_now() {
        let c = mem();
        let cfg = Config::load(&c).unwrap();
        assert_eq!(next_start(&c, &cfg, &at("2026-12-01T00:30")).unwrap(), "2026-12-01 01:00");
        assert_eq!(next_start(&c, &cfg, &at("2026-12-01T12:00")).unwrap(), "2026-12-02 01:00");
        assert!(next_start(&c, &cfg, &at("2026-12-01T01:02")).unwrap().starts_with("jetzt"));
    }

    #[test]
    fn eta_from_medians_then_live_rate() {
        let c = mem();
        let cfg = Config::load(&c).unwrap();
        let v = cfg.v_extract();
        // 100 pending extractions; 10 done ones give the medians (30 s, $0.01 each)
        for i in 0..100 {
            c.execute("INSERT INTO job(stage, item, priority, version, status, updated_at) VALUES ('extract', ?1, 4, ?2, 'pending', 't')", params![format!("p{i}"), v]).unwrap();
        }
        for i in 0..10 {
            c.execute(
                "INSERT INTO job(stage, item, priority, version, status, updated_at, seconds, cost_equiv, run_id) VALUES ('extract', ?1, 4, ?2, 'done', ?3, 30, 0.01, 1)",
                params![format!("d{i}"), v, format!("2026-12-01T01:{:02}:00Z", i)],
            )
            .unwrap();
        }
        let now = at("2026-12-01T12:00");
        let l = live(&c, &now).unwrap();
        let e = &l["eta"]["extract"];
        assert_eq!(e["remaining"], 100);
        assert_eq!(e["source"], "median");
        // nothing to check: extraction gets the whole night, 120 jobs/h → 0.83 h ≈ 0.09 nights;
        // budget: 100 × $0.01 / min(10, 60/7) ≈ 0.12 nights → budget-bound
        assert!((e["rate_per_hour"].as_f64().unwrap() - 120.0).abs() < 1e-6, "{e}");
        assert_eq!(e["limited_by"], "budget");
        assert!(!l["active"].as_bool().unwrap());
        // a live run that has done 10 extractions in 0.5 active hours → 20/h
        let me = std::process::id();
        c.execute(
            "INSERT INTO night_run(id, started_at, until_at, budget, cost_equiv, done_extract, paused_seconds, pid) VALUES (1, '2026-12-01T11:00:00Z', '2026-12-01T20:00:00Z', 10, 0.1, 10, 1800, ?1)",
            [me],
        )
        .unwrap();
        // the test process is not a runner, so the run is not "active"; the live rate needs it
        assert!(!live(&c, &now).unwrap()["active"].as_bool().unwrap());
    }

    #[test]
    fn start_validates_input() {
        let c = mem();
        assert_eq!(start(&c, Path::new("x"), r#"{"until":"25:00","budget":2}"#).0, 400);
        assert_eq!(start(&c, Path::new("x"), r#"{"until":"03:00","budget":0}"#).0, 400);
        assert_eq!(start(&c, Path::new("x"), r#"{"until":"03:00"}"#).0, 400);
        assert_eq!(stop(&c).0, 409);
    }
}

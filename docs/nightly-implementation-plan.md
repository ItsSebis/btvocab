# Implementation plan: nightly fact-check runner

Status: draft, 2026-11-30. Implements docs/nightly-factcheck-spec.md (the spec). Section numbers
like "spec §5.2" point there.

## 0. What the current code gives us, and what's missing

Relevant code today:

- `claudecli::run` (src/claudecli.rs) runs one `claude -p` call and returns tokens, cost
  equivalent, seconds and turns. Every failure is a plain `anyhow` error, so a usage-limit hit
  looks the same as a timeout or bad JSON.
- `claims::run_cli`, `faith_cli` and `check_cli` work on a *speech set* and skip what is already
  in the DB. That makes them resumable, but they aren't per-job. `check_cli` also has its own
  thread pool.
- Claims are keyed `"{speech_id}#{index}"`, with the index taken from the extraction reply. Keys
  are only stable for one extraction version, which is a second reason the backlog needs one fixed
  version (spec §3.1).
- The DB is already in WAL mode. There is no `busy_timeout` yet.
- An interactive Claude Code session shows up as `/proc/<pid>/comm` = `claude` (checked on this
  machine, CLI 2.1.332). The runner's own `claude -p` children look the same, so the spec's
  child-pid exclusion is needed.
- Current data: Haiku extraction exists only as prompt v1 (batch5, 29 speeches). Prompt v2 so far
  ran only on Gemini.

The spec leaves four gaps. The plan fills them as follows (marked **[plan]**; say if any should
change):

1. **[plan] Extract job = one speech, not one batch.** The runner takes up to 5 pending extract
   jobs of the same priority and sends them in one call, then splits the usage by word share, as
   `run_cli` already does. Speeches missing from the reply stay `pending`. Batches never have to
   be stored, and enqueue stays trivially idempotent.
2. **[plan] Per-job usage columns.** `job` gets `cost_equiv`, `seconds`, `input_tokens` and
   `output_tokens`. The weekly cap needs spend across partial nights and manual runs. The
   window-end rule needs median job time per stage.
3. **[plan] Downstream jobs are created when their input exists:**
   - extract done → a faith job, but only for speeches that are check targets (new-speech top 3,
     manual, or sample)
   - faith done → a check job for each claim that is asserted and `faithful = ja`

   Faith therefore never runs on all 125k speeches, which would cost about as much as extraction.
4. **[plan] Drawing the sample without faith-checking everything.** Within each party × WP
   stratum, rank the extracted claims by `hash(seed, claim_key)`. `claims enqueue` walks that
   order and queues faith jobs for the speeches of the top-ranked claims, until the stratum has
   150 faithful claims checked or queued. Claims that fail faithfulness drop out and the next rank
   fills in. The result is still a fixed-seed uniform sample of faithful claims, and it can be
   reproduced.

Smaller points:

- **[plan]** Priorities 1–2 (new speeches, manual requests) always go first. The check share
  (spec §5.1a) only splits the night budget between P3 (sample checks) and P4 (extraction
  backlog), and unused share spills over in both directions. Faith counts toward the check side.
- **[plan]** One `pipeline` row in `night_config` fixes the versions: extract model, variant,
  prompt version, faith model, check model and check version. `job.version` stores a short tag
  (`x2`, `f1`, `c9`). Phase 0 only changes this row.

## 1. Milestones

Each milestone ends with `cargo test` green, a PROGRESS.md entry and a commit. "Delegate" follows
the delegation rule (sonnet/haiku for well-specified parts, reviewed by me).

### M1: plumbing (no behaviour change)

- `claudecli`: add `CliError::Limit { message, reset: Option<String> }`, detected by matching
  `hit your .* limit` in `result`/stderr. Return it via `anyhow::Error::downcast_ref`, so callers
  that don't care stay unchanged.
  - Record the CLI-reported model id (`modelUsage` keys in the JSON result) in `CliReply`.
  - Add a CLI version check (`claude --version`) for the runner.
- `db::open`: `PRAGMA busy_timeout = 10000`.
- Fake CLI for tests: `tests/fake-claude.sh` driven by env vars, with modes ok / limit /
  bad-json / slow. It works through the existing `BTVOCAB_CLAUDE_BIN` hook.
- Tests: limit parsing (with and without a reset time), and that a fake success parses.
- *Delegate:* fake script + tests (haiku). Error type (me).

### M2: per-job stage functions (refactor)

All three in src/claims.rs:

- `extract_job(conn, data_dir, cfg, &[PilotSpeech]) -> Result<JobUsage>`, where `JobUsage` is
  cost, seconds, tokens and the per-speech success list
- `faith_job(conn, data_dir, cfg, speech_id)`
- `check_job(conn, data_dir, cfg, claim_key)`

`run_cli`, `faith_cli` and `check_cli` become thin loops over these, keeping their CLI flags and
their thread pool. Results go into the same tables in the same row format.

- Regression check: rerun `claims alpha` on `latest:3` before and after. It must give
  byte-identical `factcheck_alpha.json` (all work is cached, so this costs $0).
- *Delegate:* sonnet with this spec. I review the diff for row-format equality.

### M3: queue (`src/nightly.rs`, part 1)

- Tables: `job` (spec §4.3 plus the usage columns), `night_run`, and `night_config` (singleton
  row: limits plus the pipeline versions). Created with `CREATE TABLE IF NOT EXISTS`; no
  `SCHEMA_VERSION` bump, so the DB isn't rebuilt.
- `claims enqueue`, idempotent through `INSERT OR IGNORE` on `UNIQUE(stage, item, version)`:
  - P1: extraction for all eligible speeches newer than the last enqueue; check targets = newest 3
    per party per sitting week
  - P2: manual requests, from the `night_request` table that the admin page fills in M7, or
    `claims enqueue --speech <id>`
  - P3: the sample walk (gap 4)
  - P4: extraction backlog, WP 21 → 18, newest → oldest
- `next_job(conn, cfg, spend)`: priority, then the check-share split, then age. Before handing a
  job out it resets stale `running` jobs (crash recovery: `running` older than the job timeout →
  `pending`).
- `night status`: counts per stage × status × priority, the last 14 nights, and ETA (spec §6.2
  logic, as text).
- Tests (in-memory DB): enqueue twice gives the same count; priority order; share split with
  spillover; downstream enqueue (extract → faith only for targets; faith → check only for faithful
  claims); the sample walk is deterministic and refills after faith failures.
- *Delegate:* sonnet, with the test list as the acceptance criteria.

### M4: runner (`src/nightly.rs`, part 2)

- `night run [--until] [--budget] [--weekly-cap] [--jobs 1] [--dry-run]`.
- Loop:
  1. Re-read `night_config` before each job.
  2. Check the stop conditions in spec §5.2 order.
  3. Take a job, mark it `running`, and run its stage function.
  4. Write the job result and update the `night_run` totals in one transaction.
- Stop conditions sit behind a `Clock` trait and an `ActiveProbe` trait, so tests use a fake clock
  and fake process tables.
- Limit hit: the job goes back to `pending` with `attempts` unchanged, and the run stops with
  `stop_reason=limit` and `limit_message`.
- More than 20 % failures after at least 10 jobs: stop with `error`.
- User-active probe: scan `/proc/*/comm == "claude"`, excluding the runner's own descendant pids
  (walk `/proc/*/stat` for ppid). While a session is active, check again every 5 min. Log each
  pause and its duration in a `night_pause` table, which the admin page shows.
- SIGTERM (from systemd `RuntimeMaxSec`): finish writing the current job's result, then exit with
  `stop_reason=window_end`.
- `--dry-run` prints the jobs it would take, in order, until the simulated budget is used up,
  using the median cost per stage.
- Tests, with the fake CLI and fake clock:
  - each stop reason
  - a running job is not interrupted by "user active"
  - a limit hit doesn't count as an attempt
  - window end with the 2 × median rule
  - weekly cap across two runs
- *Me* (the stop logic is the risky part), with tests possibly drafted by sonnet.

### M5: systemd + update hook

- `deploy/systemd/btvocab-night.{service,timer}` as in spec §5.3.
- `update.sh` runs `btvocab claims enqueue` after `parse`. This is cheap and makes no LLM calls.
- Sebi installs the units (auto mode can't): `ln -s …` + `systemctl --user enable --now
  btvocab-night.timer`.
- First smoke test: `night run --until <now+20min> --budget 0.5` by hand during the day, with
  `pause-when-active` on, to see that it pauses while this session is open.

### M6: calibration week (spec §5.4)

Runs for 7 nights. After that `night_config` holds the budget and weekly cap, and PROGRESS.md
records the numbers.

### M7: admin page, progress view

- Dependency: `tiny_http`, small and with no async runtime.
- `src/admin.rs` serves `/api/status`, `/api/config` (GET/POST), `/api/requeue` and
  `/api/request`, bound to 127.0.0.1.
- `web/admin/` is embedded with `include_str!` and reuses `lib.js`, `charts.js` and `style.css`.
- Check: a headless-chromium screenshot in light and dark mode, as for the site.
- *Delegate:* the page to sonnet, given the API JSON shape. The server is mine.

### M8: admin page, review view + site merge

- `claim_review` table, `GET /api/review` (sorts and filters from spec §6.3), `POST
  /api/review/<key>`, keyboard flow, and two sentences of context from the speech text.
- `claims alpha` merges reviews. The site shows the "Von Menschen geprüft" badge or the
  "Unbestätigt – KI-Vorschlag" label, a correction appears over the AI suggestion, and
  `bad_extraction` claims are hidden.
- Quality panel: AI-vs-human agreement per confidence bucket.
- Test: the review merge in the alpha export.

## 2. Order and dependencies

```
M1 → M2 → M3 → M4 → M5 → M6 (7 nights)
                 ↘ M7 → M8      (can be built during M6)
Phase 0 (gold labels, date rule, check v9) — Sebi; blocks M6's *real* backlog, not M1–M5
```

M1–M5 can be built before phase 0 is done, because versions are data in `night_config`.

## 3. Open question for Sebi

**Calibration before phase 0?** Option (a): run the calibration week with the current versions
(extract v1 Haiku batch5, check v5) on new speeches only. That measures throughput and limits now,
but the results get re-run once v2 and v9 are fixed (≈ 7 × $10 equivalent of work thrown away,
on subscription quota, not money). Option (b): wait for phase 0.
**My recommendation: (a),** because quota behaviour is the biggest unknown, and measuring it
doesn't depend on prompt versions.

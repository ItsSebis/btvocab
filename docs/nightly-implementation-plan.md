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

   Faith therefore never runs on all 62k eligible speeches, which would cost about as much as extraction.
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

## 0a. Speed: quota per unit, not wall-clock

At $10 a night the sequential work finishes in about 4–5 of the 9 hours. The limit is quota per
unit of work. Measured inputs:

- Haiku extraction, prompt v1 batch5, 29 speeches, 17.6k words: 77k input and 82k output tokens,
  so about 4.6 output tokens per speech word. Output dominates the cost.
- Check v5: 66k input and 4.3k output tokens per claim, 10 turns, $0.063, 49 s.

Changes this plan makes (Sebi agreed, 2026-11-30):

1. **Extraction prompt v3, a compact output (phase 0):**
   - Sentences are numbered in the input (`[12] …`), and the model returns `"s":[12]` instead of
     copying the quote. We rebuild `q` from the speech text, so misquotes become impossible.
   - `src` is dropped, because the checker searches for sources anyway.
   - Keys are short, and v2's atomic claims and period fields stay.
   - Expected gain: about 40–60 % lower extraction cost (WP 18–21: 62k speeches, 41M words, in
     about 12–15 nights instead of about 25; spec §2 corrected for double-counted speeches).
   - It is scored in the same `claims gold-eval` as v1 and v2, so it adds no extra step. Claim
     keys stay `{speech_id}#{index}`.
   - **Measured 2026-11-30** (30 gold speeches, haiku, batch 5, one run each): output tokens
     89.7k → 54.5k (−39 %), list-price equivalent $0.061 → $0.048 (−22 %), wall time 313 s →
     203 s (−35 %), claims 166 → 190. Input rose 102k → 209k, mostly from extra retry turns
     (18 vs 13), so cost fell by less than the expected 40–60 %; one run is noisy. Spot check:
     quotes are genuine by construction; the claim wording is v2-like (one wrong office title
     came from the model, not from v3). Backlog estimate: about 19–20 nights instead of about 25.
2. **Adaptive calibration (M6):**
   - After a night without a limit hit, the budget rises by 50 % (night and weekly cap together).
   - After a hit, it drops to 75 % of that night's spend and freezes for 3 nights.
   - The weekly cap is never raised above a hard ceiling in `night_config` (default $150), which
     protects daytime use.
3. **Auto-parallel (M4):** `--jobs auto` runs 2 parallel jobs when (budget left) ÷ (median cost
   per hour at 1 job) > (hours left in the window), and nobody is active. Otherwise it runs 1.
4. **Check reuse for repeated claims (M9, later).**
5. **Check depth cap (M10, only after an A/B test).**

Not done: regex pre-filters on speeches or sentences. They are cheap, but they drop legal and
historical claims and would bias fact density.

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
- `--jobs auto` (§0a.3). This becomes the default once calibration shows 2 parallel jobs don't
  cause limit hits.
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

### M6: adaptive calibration (replaces the fixed week in spec §5.4)

- The runner adjusts `night_config` itself after each night (§0a.2) and logs every change in
  `night_config_log` (old → new, reason), which the admin page shows.
- Done when the budget has been stable for 3 nights, there was no daytime limit hit, and the
  numbers are in PROGRESS.md. Expected time: about 3–4 nights instead of 7.
- `night config --freeze` turns the automatic adjustment off.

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

### M9: reuse checks for repeated claims

- A claim fingerprint is the normalised claim text (`claims::norm`), plus the reference period,
  plus the numbers it contains (`claimaudit::numbers`).
- Before a check job is queued, look for an existing check with the same fingerprint where:
  - its sources were published on or before the new speech's date
  - its audited confidence is at least the site gate
- If one exists, the claim gets a `claim_check` row with `reused_from = <claim_key>` and costs
  $0. The admin page shows reuse separately, and reviews propagate to all claims that share the
  fingerprint.
- Measure first: the duplicate rate on the first about 2,000 extracted speeches. Build only if it
  is at least 10 %.

### M10: check depth cap (A/B first)

- A/B on the 121 alpha claims, comparing the current settings with `--max-turns 12`. The cap
  becomes the default only if the evidence rate and audited confidence stay within the noise seen
  between replicates (v5 vs v8: 76 % vs 58 %, so use at least 2 replicates per arm) and cost per
  claim drops by 25 % or more.
- Also test sorting the sample so numeric claims come first, within each stratum (the order stays
  random within each group).
- **Result 2026-11-30, decided from existing data, no A/B run (≈ $0.04 for one probe):**
  - Turns of the 280 one-claim-per-call checks v5–v9 (haiku): ≤ 6: 11 % of calls / 6 % of cost;
    7–9: 41 / 32 %; 10–12: 30 / 34 %; 13–16: 12.5 / 18 %; > 16: 5 / 10 %. Even a cap at 12 that
    kept every result could save only the part above turn 12 ≈ 6 % of the cost (criterion ≥ 25 %).
    Long checks are not worse (evidence 73–79 % vs 79 % for 10–12 turns), so a cap would cut off
    the useful hard cases. A cap at 9 would save ≤ 20 % but the 7–9 bucket already has less
    evidence (76 %) and ≤ 6 turns much less (65 %).
  - `claude -p --max-turns 2` with WebSearch and a JSON schema still ran 5 turns and returned
    `success`: the flag is no reliable hard cap with structured output anyway.
  - Numeric first: on the 147 alpha checks (v5) numeric claims are not better value — shown after
    the gates 30 % vs 34 %, $0.205 vs $0.186 per shown claim, "nicht prüfbar" 22 % vs 15 %.
    Sorting would only bias the sample. Rejected.
  - **Decision: no depth cap, no numeric-first order.** The check stays as it is.

## 2. Order and dependencies

```
M1 → M2 → M3 → M4 → M5 → M6 (7 nights)
                 ↘ M7 → M8      (can be built during M6)
Phase 0 (extraction v3 written by me → gold labels + gold-eval v1/v2/v3, date rule, check v9) — Sebi labels; blocks the *real* backlog, not M1–M5
M9 after ≈ 2,000 speeches extracted; M10 any time (≈ $15 equivalent for the A/B)
```

M1–M5 can be built before phase 0 is done, because versions are data in `night_config`.

## 3. Open question for Sebi

**Calibration before phase 0?** Option (a): run the calibration week with the current versions
(extract v1 Haiku batch5, check v5) on new speeches only. That measures throughput and limits now,
but the results get re-run once v2 and v9 are fixed (≈ 7 × $10 equivalent of work thrown away,
on subscription quota, not money). Option (b): wait for phase 0.
**My recommendation: (a),** because quota behaviour is the biggest unknown, and measuring it
doesn't depend on prompt versions.

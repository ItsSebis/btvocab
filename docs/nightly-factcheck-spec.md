# Spec: nightly fact-check runner (`claude -p`) + admin page

Status: draft, 2026-11-30. Builds on docs/factcheck-plan.md (§9–12) and the alpha pipeline
(`claims cli` → `claims faithful` → `claims check` → `claims audit` → `claims alpha`).

## 1. Goal

Work through the rest of the database with the Claude subscription (`claude -p`) over weeks:

- Run only in a night window and within a usage budget, so it doesn't eat into daytime use.
- Stop cleanly when a limit is hit and pick up the next night.
- Show progress on a simple local admin page, which is also where AI suggestions get human
  review (lowest confidence first).

Non-goals:

- No new hosting: the public site stays static, and the admin page runs locally only.
- No API billing and no OpenRouter. An optional later hybrid is in §10.

## 2. What "the rest of the DB" can realistically mean

Measured on this machine (Haiku via `claude -p`, list-price equivalent from `total_cost_usd`):

| Stage | Unit | Measured per unit | Scope WP 18–21¹ | Total |
|---|---|---|---|---|
| Extraction (prompt v1/v2, batch 5) | 1,000 words | $0.0031, 16 s | 84 M words, ≈ 125k speeches | ≈ $260, ≈ 365 h |
| Faithfulness (1 call per speech, no tools) | speech | $0.002, 13 s | only speeches with check candidates | small |
| Check v5 (WebSearch/WebFetch, 1 claim/call) | claim | $0.063, 49 s, 66k input tokens | ≈ 650–850k claims | ≈ $45k, ≈ 10,000 h |

¹ Debate speeches with 300–2,500 words, before excluding ministers.

What this means:

- **Extracting the full corpus is feasible** in roughly 1–3 months of nights. That yields fact
  density for everything, which is the metric we can always publish.
- **Checking every claim is not feasible.** At 100–150 checks per night it would take about 15
  years.

So checks run on purpose-built subsets (§4.2):

- newest speeches each sitting week
- a stratified random sample per party × WP, big enough for honest per-party shares with
  confidence intervals
- anything requested by hand

The admin page shows this scope openly ("checked n of N, of which sample m").

## 3. Prerequisites (phase 0, before the backlog starts)

1. **Pick the extraction version with the gold set.** Sebi labels `data/gold/label.html`, then we
   run `claims gold-eval`. The backlog runs one fixed extraction version; switching later means
   re-extracting.
2. **Decide the date rule:** truth as of the claim's ref_period vs "could have been known at the
   time". Then build check prompt v9 with the surrounding sentences, which fixes the scope errors
   from §12 of the plan.
3. **Calibration week (phase 1, §5.4):** measure how much fits into one night without hitting a
   limit.

## 4. Pipeline and queue

### 4.1 Stages

One work item per unit, run in this order:

```
extract (speech batch) → faith (speech) → check (claim, only asserted && faithful=ja) → audit (claim, no LLM)
```

- Faithfulness runs **before** the check. In the alpha set it removed 39 % of claims, which saves
  those expensive check calls, and the check then judges the speaker rather than the extractor's
  wording.
- Audit makes no LLM calls (it fetches the cited sources) and runs right after each check.

### 4.2 Priorities

Highest first:

1. **New speeches** from the daily update. Extraction for all of them. Checks for the newest 3
   speeches per party per sitting week (≈ 15 speeches, ≈ 70 faithful claims a week).
2. **Manual requests** from the admin page ("check this speech").
3. **Stratified check sample:** per party × WP 18–21, a fixed-seed random draw of faithful claims,
   150 per stratum. That gives a 95 % CI of about ±5 points on a 10 % share and comes to about
   3,600 checks in total.
4. **Extraction backlog:** WP 21 → 18 and newest → oldest, then WP 1–17 if wanted.

The sample in step 3 can only be drawn from speeches already extracted. It grows per WP as
extraction of that WP finishes; until then it is drawn from what exists and marked "vorläufig".

### 4.3 Queue table

New table:

```sql
CREATE TABLE job (
  id INTEGER PRIMARY KEY,
  stage TEXT NOT NULL,            -- extract | faith | check
  item TEXT NOT NULL,             -- speech id(s) or claim key
  priority INTEGER NOT NULL,      -- 1..4 as above
  version TEXT NOT NULL,          -- prompt version used (extract v / check v / faith v)
  status TEXT NOT NULL,           -- pending | running | done | failed | skipped
  attempts INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  run_id INTEGER,                 -- which night
  updated_at TEXT NOT NULL,
  UNIQUE (stage, item, version));
CREATE TABLE night_run (
  id INTEGER PRIMARY KEY, started_at TEXT, ended_at TEXT,
  stop_reason TEXT,               -- window_end | budget | limit | weekly_cap | user_active | error | done
  calls INTEGER, cost_equiv REAL, input_tokens INTEGER, output_tokens INTEGER,
  done_extract INTEGER, done_faith INTEGER, done_check INTEGER, failed INTEGER,
  limit_message TEXT);
```

- `claims enqueue` fills the queue idempotently: rerunning it never duplicates jobs.
- Results go into the existing tables (`claim_pilot`, `claim_faith`, `claim_check`,
  `claim_audit`), so the queue only orchestrates.
- Failed jobs retry up to 3 times, on later nights; after that they are `failed` and listed on the
  admin page.
- Changing a prompt version never silently re-runs old items. New versions apply to new jobs, and
  re-running is an explicit "requeue" action.

## 5. The night runner

### 5.1 Command

```
btvocab night run [--until 07:00] [--budget 6.0] [--weekly-cap 30.0] [--jobs 1] [--dry-run]
btvocab night status          # queue counts, last nights, ETA (same data as the admin page)
btvocab claims enqueue        # (re)build the queue from DB state + priorities
```

The `night run` loop:

- Take the next pending job by priority and run the stage function. These are the existing code
  paths, refactored so they work on a single job.
- Write the result and update `night_run` after every job, so killing the runner never loses work.

### 5.2 Stop conditions

Checked before each job; the first that applies ends the night:

- **Window end:** `--until`. Don't start a job that can't finish, assuming 2 × the median job time
  for that stage.
- **Night budget:** the sum of `cost_equiv` this night ≥ `--budget`. This uses the list-price
  equivalent as a proxy, because `claude -p` reports no remaining quota.
- **Weekly cap:** the sum over the last 7 days ≥ `--weekly-cap`. This protects the subscription's
  weekly limit, which also covers Sebi's daytime use.
- **Limit hit:** the CLI reply contains "hit your … limit" (seen as "You've hit your 5-hour
  limit"). The runner records the message, including any reset time, and stops for the night
  without retrying. The job goes back to `pending` and its attempt doesn't count.
- **User active (optional, default on):** a `claude` process is running that was not started by
  the runner, i.e. one whose working directory is not `data/claude-cli/`. The runner then pauses
  for 15 minutes, and stops if that continues past the window end. This keeps its 5-hour windows
  out of the way of a late-night session.
- **Queue empty.**

The sequence is deliberately one job at a time (`--jobs 1`) by default. Throughput isn't the
bottleneck here, the quota is, and fewer parallel calls make limit hits rarer and clean stops
easier.

### 5.3 Scheduling (systemd user units, workstation)

`deploy/systemd/btvocab-night.timer`:

```ini
[Timer]
OnCalendar=*-*-* 01:00:00
Persistent=false         # a missed night is skipped, not run in the morning
```

`deploy/systemd/btvocab-night.service`:

```ini
[Service]
Type=simple
ExecStart=%h/projects/btvocab/target/release/btvocab night run --until 07:00
RuntimeMaxSec=6h30min    # hard stop even if the runner misbehaves
Nice=15
```

- It needs the `claude` login on the workstation (it already works there) and must not collide
  with `btvocab-update` at 07:30: `--until 07:00` plus `RuntimeMaxSec`.
- Concurrency: SQLite in WAL mode with `busy_timeout` 10 s, because the runner, the daily update
  and the admin server all write.

### 5.4 Calibration (phase 1, first week)

- Start with a conservative `--budget 3` per night and raise it each night with no limit hit:
  3 → 5 → 8 → … The admin page shows `stop_reason` per night, so this is visible.
- What we know so far: one 5-hour window handled about 100 check calls at 2 parallel without a
  limit (≈ $6 equivalent). The first attempt, at 3 parallel while an interactive session was also
  running, hit the limit after about 22.
- The real night capacity and the effect on the weekly limit are unknown and only measurable here.
  This spec doesn't assume them.

Rough capacity at about $6 per night:

| Work | Per night | Time needed |
|---|---|---|
| Extraction | ≈ 2M words ≈ 3,000 speeches | WP 18–21 in ≈ 45 nights |
| Checks | ≈ 95 | the 3,600-claim sample in ≈ 40 nights |

Weekly upkeep (new speeches) is about 70 checks plus about 1 night of extraction. The default mix
gives checks priority up to ~50 % of the night budget and fills the rest with extraction.

## 6. Admin page

### 6.1 Form

- `btvocab admin [--port 8787]` runs a small HTTP server, bound to **127.0.0.1 only**. From
  another device, use an SSH tunnel; no auth is built in.
- Dependency: `tiny_http`, or a minimal handler on `std::net`. The HTML, JS and CSS are embedded
  with `include_str!` from `web/admin/` and reuse `lib.js`, `charts.js` and `style.css` from the
  site.
- Plain JSON API: `GET /api/status`, `GET /api/review?…`, `POST /api/review/<key>`,
  `POST /api/requeue`.

### 6.2 Progress view (`#/`)

- **Status line:** running / paused (user active) / waiting for window (next start 01:00) /
  stopped for limit (message, reset time).
- **Progress bars per stage and WP:** extracted speeches of eligible ones, faith-checked, checked
  (sample m of 3,600 + new + manual), human-reviewed. Each bar shows its version.
- **Nights table (last 14):** start and end, stop reason, calls, $ equivalent, tokens, jobs done
  per stage, failures. Plus a small bar chart of $ per night against the budget and weekly cap.
- **ETA per stage:** remaining items ÷ median throughput of the last 7 nights, shown with its
  spread ("≈ 6–9 weeks"), not as a date.
- **Queue:** pending count per priority, plus a list of `failed` jobs with error text and a
  requeue button.
- **Quality panel:**
  - faithfulness pass rate
  - verdict mix
  - audit evidence rate
  - AI-vs-human agreement per confidence bucket (from reviews, §6.3). This shows whether the
    shown-on-site gate (audited ≥ 60) is right.

### 6.3 Review view (`#/review`)

**Default list:** all checked claims not yet reviewed, sorted by **audited confidence
ascending**, so the weakest AI work comes first.

- **Other sort orders:** model confidence, date, and "risk" (widerlegt with high confidence
  first), because a confident wrong "widerlegt" against a named MP is the costliest error.
- **Filters:** party, WP, bloc, verdict, faithfulness (passed / failed), source (new / sample /
  manual), shown-on-site yes/no.

Each card shows:

- the quote, with **two sentences of context before and after** from the speech text, plus
  speaker, date and a link to the Plenarprotokoll
- the extracted claim, with the faithfulness verdict and reason
- the AI verdict, note, value and self-assessment, with model / rubric / audited confidence
- the sources, each with:
  - tier and read mode (volltext / ausschnitt)
  - the evidence quote
  - whether the audit found the value or quote in the fetched page

Actions (keyboard shortcut in brackets):

- **Bestätigen** `[b]`: the AI verdict stands.
- **Korrigieren** `[k]`: choose a verdict, a note (required) and an optional source URL.
- **Extraktion falsch** `[e]`: the claim doesn't reflect the speech. Excluded, and counts as a
  faithfulness false negative.
- **Nicht prüfbar** `[n]`.
- **Überspringen** `[s]`.
- Next item: `j`/`k` or `→`/`←`.

New table:

```sql
CREATE TABLE claim_review (
  claim_key TEXT NOT NULL, check_model TEXT NOT NULL, check_version INTEGER NOT NULL,
  ai_verdict TEXT, ai_audited INTEGER,                 -- snapshot of what was reviewed
  action TEXT NOT NULL,                                -- confirm | correct | bad_extraction | not_checkable | skip
  verdict TEXT, note TEXT, source_url TEXT,
  reviewed_at TEXT NOT NULL,
  PRIMARY KEY (claim_key, check_model, check_version));
```

### 6.4 Effect on the public site

- `claims alpha` (later `claims export`) merges reviews:
  - Reviewed claims get the badge "Von Menschen geprüft" and the human verdict.
  - A correction replaces the AI verdict, and the AI suggestion stays visible underneath.
  - `bad_extraction` claims are never shown.
- This is the step from "KI-Vorschlag" to a real verdict, as the plan requires ("verdicts only by
  humans with a source").
- The daily update publishes them with the next site build.

## 7. Code layout

| File | Contents |
|---|---|
| `src/nightly.rs` | queue (enqueue, next job, status), runner loop, stop conditions, limit detection, user-active check |
| `src/claims.rs` | refactor `run_cli`, `faith_cli` and `check_cli` into per-job functions (`extract_job`, `faith_job`, `check_job`); the batch commands stay as thin wrappers |
| `src/claudecli.rs` | typed error for the usage limit (`CliError::Limit { message, reset }`), so the runner can tell it apart from other failures |
| `src/admin.rs` | HTTP server, JSON API, review writes |
| `web/admin/` | `index.html`, `admin.js` (progress and review views) |
| `deploy/systemd/` | `btvocab-night.service`, `btvocab-night.timer` |

Tests:

- queue idempotency
- priority order
- stop conditions, with a fake clock and a fake CLI via `BTVOCAB_CLAUDE_BIN` (the hook already
  exists)
- limit-message parsing
- review merge into the alpha export

## 8. Phases

| Phase | Content | Done when |
|---|---|---|
| 0 | gold eval → extraction version; date-rule decision; check prompt v9 with context | versions fixed in config |
| 1 | queue + runner + systemd + `night status`; calibration week with only new speeches + 500 sample checks | 7 nights logged, budget set, no daytime limit hit |
| 2 | admin page: progress + review; review merge into the site | first 100 reviews; AI-vs-human agreement shown |
| 3 | backlog: extraction WP 21→18, stratified sample grows per WP | density for all WP 18–21 speeches on the site |
| 4 (optional) | WP 1–17 extraction (text protocols, different speech structure, check feasibility) | — |

## 9. Risks

- **Quota unknown or changing:** budget, weekly cap and limit detection are all conservative and
  adjustable; the calibration week measures before scaling.
- **CLI behaviour changes** (flags, JSON shape, limit message): a CLI version check at start, and a
  failure rate > 20 % in one night stops the runner with `stop_reason=error`.
- **Model drift:** results store the model alias (`haiku`), so in the admin quality panel a model
  update can look like a quality jump. Record the CLI-reported model id per job (in `raw`).
- **Review load:** 3,600 sample checks are too many to review all of them. Reviewing focuses on
  low confidence and high risk; per-party statistics use a random review subsample (e.g. 30 per
  party) to estimate AI accuracy.
- **Named MPs:** claims stay hidden unless they pass the faithfulness gate and the audit gate, and
  the KI-Hinweis stays. "Widerlegt" against a person ideally only goes public after human review
  (decision below).

## 10. Open decisions for Sebi

1. Night window: 01:00–07:00 OK? Weekends longer?
2. Starting budget per night and weekly cap. Suggested: start at $3, weekly cap $30 equivalent.
   That number is only a proxy for the subscription quota.
3. Publish "widerlegt" only after human review? Recommended: yes.
4. Pause when you are using Claude interactively? Recommended: yes.
5. Admin on the workstation only, or reachable from the ZimaBoard network (would need auth)?
   Recommended: localhost only, with an SSH tunnel.
6. Hybrid option: run extraction (the bulk of the tokens, no tools needed) on Gemini via
   OpenRouter instead, about $130–210 real money for WP 18–21 in days instead of weeks. That keeps
   the subscription quota for checks.

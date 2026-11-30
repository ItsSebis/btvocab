# Spec: nightly fact-check runner (`claude -p`) + admin page

Status: decided, 2026-11-30 (Sebi's decisions in §10). Builds on docs/factcheck-plan.md (§9–12) and the alpha pipeline
(`claims cli` → `claims faithful` → `claims check` → `claims audit` → `claims alpha`).

## 1. Goal

Work through the rest of the database with the Claude subscription (`claude -p`) over weeks:

- Run only in a night window and within a usage budget, so it doesn't eat into daytime use.
- Stop cleanly when a limit is hit and pick up the next night.
- Show progress on a simple local admin page, which is also where AI suggestions get human
  review (lowest confidence first).

Non-goals:

- No new hosting: the public site stays static, and the admin page runs locally only.
- No API billing and no OpenRouter: everything, extraction included, runs on the subscription (decision §10.6).

## 2. What "the rest of the DB" can realistically mean

Measured on this machine (Haiku via `claude -p`, list-price equivalent from `total_cost_usd`):

| Stage | Unit | Measured per unit | Scope WP 18–21¹ | Total |
|---|---|---|---|---|
| Extraction (prompt v1/v2, batch 5) | 1,000 words | $0.0031, 16 s | 41 M words, ≈ 62k speeches² | ≈ $126, ≈ 180 h |
| Faithfulness (1 call per speech, no tools) | speech | $0.002, 13 s | only speeches with check candidates | small |
| Check v5 (WebSearch/WebFetch, 1 claim/call) | claim | $0.063, 49 s, 66k input tokens | ≈ 650–850k claims | ≈ $45k, ≈ 10,000 h |

¹ Debate speeches with 300–2,500 words, before excluding ministers.
² Corrected 2026-11-30: the first estimate (84 M words, 125k speeches) counted WP 18–20 twice (Zenodo and XML copies of the same speech). The queue's eligibility filter gives 61,896 speeches.

What this means:

- **Extracting the full corpus is feasible** in roughly 4 weeks of nights (≈ 2 weeks with extraction v3, plan §0a). That yields fact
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
btvocab night run [--until 10:00] [--jobs 1] [--dry-run]   # limits from night_config, flags override
btvocab night status          # queue counts, last nights, ETA (same data as the admin page)
btvocab night config [--budget 10] [--weekly-cap 60] [--until 10:00] [--check-share 0.5] [--pause-when-active on|off]
btvocab claims enqueue        # (re)build the queue from DB state + priorities
```

The `night run` loop:

- Take the next pending job by priority and run the stage function. These are the existing code
  paths, refactored so they work on a single job.
- Write the result and update `night_run` after every job, so killing the runner never loses work.

### 5.1a Configuration (easy to change)

Limits live in a one-row table `night_config` (window end, night budget, weekly cap, check share, pause on/off).
They can be changed three ways, and every change applies from the next job, with no restart:
- `btvocab night config …`
- a small form on the admin page
- flags on `night run`, which override for that one night only

Defaults:

| Setting | Default |
|---|---|
| window | 01:00–10:00 |
| night budget | $10 equivalent |
| weekly cap | $60 equivalent |
| check share | 50 % |
| pause when active | on |

Haiku is cheap, so the limits start higher than in the draft. The calibration week still watches for limit hits.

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
- **User active (default on, costs no tokens):** before each job, the runner looks for a `claude`
  process on this machine that is not its own child. It walks the process table (`/proc/*/stat`
  for the parent pid, `/proc/*/comm`) and compares against its own child pids.
  - If one is found, the runner starts no new job and checks again every 5 minutes, until the
    window ends.
  - It does **not** kill a job that is already running, because that would waste the tokens
    already spent. The current job finishes, typically within 15–60 s, and then the runner pauses.
  - Each pause is logged, with how long it lasted.
  - Sessions on other machines and on claude.ai can't be detected. The limit-hit stop covers those.
- **Queue empty.**

The sequence is deliberately one job at a time (`--jobs 1`) by default. Throughput isn't the
bottleneck here, the quota is, and fewer parallel calls make limit hits rarer and clean stops
easier.

### 5.3 Scheduling (systemd user units, workstation)

`deploy/systemd/btvocab-night.timer`:

```ini
[Timer]
OnCalendar=*-*-* 01:00:00   # window end comes from night_config (default 10:00)
Persistent=false         # a missed night is skipped, not run in the morning
```

`deploy/systemd/btvocab-night.service`:

```ini
[Service]
Type=simple
ExecStart=%h/projects/btvocab/target/release/btvocab night run
RuntimeMaxSec=9h30min    # hard stop even if the runner misbehaves (window max 01–10 + margin)
Nice=15
```

- It needs the `claude` login on the workstation, which already works there.
- It overlaps with `btvocab-update` at 07:30. That is fine: the update doesn't use `claude`, and
  SQLite WAL handles both writing. The runner picks up new speeches the update adds that morning
  (`claims enqueue` runs at the end of update.sh).
- From about 07:00 the "user active" pause matters most: a morning Claude session pauses the
  runner automatically.
- Concurrency: SQLite in WAL mode with `busy_timeout` 10 s, because the runner, the daily update
  and the admin server all write.

### 5.4 Calibration (phase 1, first week)

- Start with the default $10 per night. If a night ends with `limit`, lower the budget; if a week
  has none, raise it. The admin page shows `stop_reason` per night and has the config form.
- What we know so far: one 5-hour window handled about 100 check calls at 2 parallel without a
  limit (≈ $6 equivalent). The first attempt, at 3 parallel while an interactive session was also
  running, hit the limit after about 22.
- The real night capacity and the effect on the weekly limit are unknown and only measurable here.
  This spec doesn't assume them.

Rough capacity at $10 per night with a 50 % check share (time is not the bottleneck: 9 h hold about
$20 of sequential work):

| Work | Per night | Time needed |
|---|---|---|
| Extraction | $5 ≈ 1.6M words ≈ 2,400 speeches | WP 18–21 in ≈ 25 nights |
| Checks | $5 ≈ 80 | the 3,600-claim sample in ≈ 45 nights |

Weekly upkeep (new speeches) is about 70 checks plus less than one night of extraction. Checks get
priority up to the check share of the night budget; extraction fills the rest. Budget a check share
doesn't use goes to extraction, and the reverse.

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
  - Unreviewed AI verdicts are shown too, including "widerlegt". Every card gets a prominent label
    "Unbestätigt – KI-Vorschlag" next to the verdict badge, in a different style from the
    reviewed badge. The section heading carries the count ("n davon unbestätigt").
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
  the KI-Hinweis stays. Unreviewed verdicts, including "widerlegt", are shown with a clear
  "Unbestätigt" label (§6.4).

## 10. Decisions (Sebi, 2026-11-30)

1. **Window** 01:00–10:00.
2. **Budget:** Haiku is cheap, so start higher ($10 a night, $60 a week, in list-price
   equivalent), changeable without code (`night config`, admin form, flags). See §5.1a.
3. **Unreviewed verdicts,** including "widerlegt", are shown on the public site with a clear
   "Unbestätigt" label. The site's real audience is Sebi.
4. **Pause** while Claude runs interactively on this machine, without wasting tokens: no new job
   starts, and a running job finishes. See §5.2.
5. **Admin page** on localhost only; use an SSH tunnel from other devices.
6. **Everything runs on the subscription** (`claude -p`), extraction included. No OpenRouter.

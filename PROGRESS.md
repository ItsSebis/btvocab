# Progress / resume log

Single source of truth for "where are we". **Update and commit at each milestone.** A fresh session should read this, `git log --oneline`, and `git status`, then continue at "Next".

Plan: see PLAN.md. Data notes: docs/zenodo-cpp-bt.md.

## Conventions
- Data lives in `data/` (gitignored). Zenodo file: `data/zenodo/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip` (md5 `9b03325c65c6930bc5e44d4206ce3d42`); re-download URL in docs/zenodo-cpp-bt.md.
- DB: `data/btvocab.sqlite` (rebuildable: `btvocab import-zenodo <zip>`; import is idempotent — drops & recreates zenodo rows).
- Modules: `main.rs` (CLI), `db.rs` (schema), `zenodo.rs` (import), `text.rs` (tokenize/sentences/stem/syllables), `metrics.rs` (MTLD, HD-D, readability), `analyze.rs` (driver).
- Pure modules (`text.rs`, `metrics.rs`) have unit tests; `cargo test` must pass before commit.

## Done
- [x] Phase 0 scaffold: clap CLI stubs, .gitignore, README (873f300)
- [x] Zenodo Reden_Gesamt downloaded + inspected → docs/zenodo-cpp-bt.md
- [x] Deps added: csv, zip (deflate only), rusqlite (bundled), unicode-segmentation, rust-stemmers

- [x] `import-zenodo` → SQLite speech/comment/quote (13 s); role normalization + `role_kind` (regierung/bundesrat/chair/other); `chair_suspect` flag (1.4%); party inference incl. curated `config/speaker_parties.csv` (embedded via include_str!)
- [x] syllable heuristic: diphthong-aware nuclei (Steuer=2, Abgeordnete=5)
- [x] `text.rs` + `metrics.rs` (sonnet subagent, merged): words, sentences, syllables, Stemmer, ttr, mtld, hdd, readability, speech_metrics

- [x] `stats.rs` (sonnet, merged): log_odds (Fightin' Words), top_words, speaker_bootstrap, mean/median/quantile
- [x] **Milestone 1**: `analyze` — incremental metrics table (METRICS_VERSION; 78k speeches in ~6 s on 8 cores), summary per WP×party with speaker-level means + 95% speaker-bootstrap CIs → `data/summary.csv`; flags `--exclude-government`, `--min-tokens`, `--wahlperiode`
  - Sanity: MTLD mildly length-dependent (inverted U, median 95–110 across length bins); HD-D flat >200 tokens. Party gap (AfD/Linke ~120 vs SPD/Grüne/Union ~104) larger than length effect.

- [x] **Milestone 2**: `btvocab words` — Fightin' Words log-odds per party vs other parties of same WP, lowercased word forms, prior = WP-pooled counts (alpha0 10k) → `data/distinctive_words.csv` (~1.3 s). CIs (milestone 2b) done via speaker bootstrap in `analyze`.
- [x] Tokenizer keeps gendered forms as one token ("Bürger/-innen" — protocols' rendering of spoken gendering); METRICS_VERSION=2

- [x] **Milestone 4**: `comments.rs` parser (sonnet, merged; 0.4% of 67k WP21 events unclassified) + `btvocab interactions` → party×party matrices (applause/heckle/… per 100 speeches of receiving party) → `data/interactions.csv`. Sanity: coalition partners applaud each other (WP21 CDU/CSU↔SPD ~275/100 speeches).

- [x] README: quick start, subcommands, methodology, first results (haiku draft, reviewed/fixed)
- [x] **Milestone 5**: `btvocab report` → `data/report.html` (single file, inline SVG, no JS; light/dark; dot plots w/ CIs, summary table, distinctive words, applause/heckle heatmaps; verified via headless-chromium screenshots)

## Phase 1 (done unless marked)
- [x] Schema v2 (5f277ad): speech.id = 'zen:'/'xml:' + rede_id; `rede_id`, `top_id`, `top_title`; `protocol` table; old DBs auto-rebuilt (PRAGMA user_version). Analysis prefers source 'bt-xml' over Zenodo for the same rede_id.
- [x] `src/xmlparse.rs` (sonnet, merged): quick-xml streaming parser; Segment{Main,Chair,Other}; main_text() = main speaker only; TOP id/title; anlagen speeches; <5 ms/protocol
- [x] `src/dip.rs` + `fetch`: key resolution with auto-refresh on 401 (tested with a bogus cached key), DIP listing (cursor paging), XML → data/raw/xml/WW/WWNNN.xml, `protocol` table, incremental via DIP `aktualisiert` (2nd run: 565 unchanged). WP 18–21: 811 protocols (245/239/214/113), 660 MB; 21/113 'no_xml_yet'. `fetch --archive --wahlperiode 1-18` for ppNN.zip.
- [x] `parse`: 809/810 protocols → 86,178 speeches (WP 18–21) in ~36 s; incremental by file fingerprint; rejects mislabelled files (18020.xml = session 21 → Zenodo fallback); cleans duplicated speaker blocks ("SPDSPD"), unknown Fraktion → NULL → inferred
- [x] Validation vs Zenodo: 100% rede_id overlap (78,188), +7,990 new WP 21 speeches, party agreement 99.998%, text length ratio median 1.000, chair phrases 550→0. Script: scratchpad validate.py (logic: compare by rede_id).
- [x] Report: shared x-axis per metric across WPs (era comparability); README results regenerated from CSVs (WP 18–21)

## Website + deployment (2026-11-29, user request)
- User: polished website, Docker service on ZimaBoard (weak CPU) → build here, push to GHCR, Zima pulls automatically. Git now configured by user with GPG signing (user sebi@sebis.net) — commit normally, no -c overrides.
- [x] `btvocab export` → build/site/data/*.json + CSVs (contract: docs/website.md); DIP-date fallback for malformed XML dates (WP 18 sessions 13–18 had sitzung-datum="02014")
- [x] Party palette validated (docs/website.md); deploy/: Dockerfile (nginx:1.29-alpine), nginx.conf, build-site.sh, update.sh (fetch→parse→export→docker build/push if content hash changed), systemd user timer, zima/docker-compose.yml (nickfedor/watchtower — containrrr archived 2025-12-17, broken on Docker 29+)
- [x] web/ frontend merged (66.8 KB vanilla JS; reviewed screenshots light/dark/mobile)
- [x] WP 1–17 segmenter PLAN in docs/historical.md (survey: prototype recall .974 / precision .980 vs WP 18 XML; era layouts; acceptance criteria; milestones)
- [ ] BLOCKED on user: (a) docker socket access (`sudo usermod -aG docker sebi` + re-login), (b) `gh auth refresh -s write:packages` for GHCR push, (c) make GHCR package public once (or docker login on Zima), (d) start compose on Zima, (e) enable timer: `systemctl --user enable --now btvocab-update.timer` (needs linger for running while logged out: `loginctl enable-linger sebi`)
- [ ] Push code to GitHub? (repo public)

## Fact-check / emotion (user request 2026-11-29) — PLAN ONLY
- [x] docs/factcheck-emotion.md: emotion via ed8 dictionary (+LLM validation), topic×emotion via CAP coding of agenda titles; fact-checking only as per-claim evidence (Tier A existing fact-checks, Tier B statistics + human review, Tier C triage only), fact density; NO honesty ranking (told user why). Cost table (Opus 5.5 default vs Haiku 5.5, batch). Decisions pending from user (publish verdicts? budget/model? API keys).

## 2026-11-29 (later)
- Pushed to GitHub (user: old commit authors don't matter). Push after each milestone from now on.
- [x] docs/findings-afd-mtld.md: AfD MTLD lead robust to length, topic (within-TOP +12..+17), speakers; mechanism = fewer function words, far fewer "wir", more evaluative coinages/rare words, rhetorical register; Linke same profile. Proposed website explainer + new cheap metrics (function-word share, wir/Sie rate, rare words, rhetorical questions) — not yet implemented.
- [x] Budget estimates in docs/factcheck-emotion.md §3 (measured corpus sizes; scenarios $0 / ≈$20 Haiku / ≈$710 Opus for WP 18–21; full corpus ≈$70 / ≈$2,650; human review is the real cost). User: plan only for now; Anthropic API key "soon".
- [x] Segmenter milestone 1 merged (src/oldtext.rs, src/textarchive.rs, `validate-text`, `parse --archive`): WP 18 text vs XML speech recall 0.995 / precision 0.969 (0.976 w/o 5 sessions with incomplete XML), word ratio median 1.000; WP 14–17 parsed into live DB: 96,729 speeches in ~21 s.
- [x] Fixed xmlparse bug found by validation: inline speech text after the speaker announcement was dropped (~5k paragraphs WP 18–20).
- [x] Party inference for text speeches (no speaker ids): name-based, same WP or ±1 WP; curated config/speaker_parties_names.csv (Lafontaine etc.); CDU/CSU labels unified. Remaining unassigned gov speeches: 127/12/41/46 (WP 14–17).
- [x] Follow-up: interjections leaked into head roles are stripped (kept as comments).
- [x] Segmenter WP 1–13 (unwrapped layout, WP 1–2 captions/opening formula/small parties), ToC cross-check in `validate-text` for WP < 18 (recall 0.973–0.994 per WP), MdB-Stammdaten speaker ids (`fetch --stammdaten`, MP heads 98.6–100% resolved), `text::normalized_words` (ß→ss reform, OCR umlaut loss; not wired into metrics yet → METRICS_VERSION bump when wired). Details and numbers: docs/historical.md "Status". WP 1–17: 369,813 text speeches in ~90 s.
- [ ] Live DB: re-run `fetch --stammdaten` + `parse --archive --wahlperiode 1-17` (re-parses automatically: segmenter version + Stammdaten are part of the fingerprint); website export default still WP 14–21.
- Website export default now WP 14–21; update.sh parses archives (incremental).

## 2026-11-29 (night) — user: do website explainer + style metrics, all segmenter steps, then ed8 emotions
- [x] Style metrics (src/style.rs, config/function_words.txt): pct_function, wir_rate, sie_rate, question_rate, exclaim_rate per speech (METRICS_VERSION 3); pct_rare in a 2nd pass per WP (table rare_state, fingerprint → only changed WPs redone). New metrics columns are added in place (db::ADDED_COLUMNS), no schema rebuild.
- [x] Website: MTLD = "Abwechslung im Wortgebrauch", explainer box, grouped metric select, PDS coloured like Linke.
- [x] Segmenter milestones 2–5 + role-interjection fix merged (agent branch): WP 1–17 from text archives, 369,813 speeches (~90 s), MdB-Stammdaten speaker ids (`fetch --stammdaten`, src/stammdaten.rs, table mdb_fraktion), spelling/OCR normalisation (text::normalized_words) now used by all lexical metrics, words, style and emotions (METRICS_VERSION 4, EMOTION_VERSION 3). Status/known issues: docs/historical.md.
- [x] Site covers WP 1–21; WP 12 Grünen/PDS labels unified; historical small parties grey + labelled; trend lines only for parties in ≥ 3 WPs; interactions understand old party names (CDU, DP, BP, Zentrum, KPD, …) and attribute "Regierungsparteien/Koalitionsfraktionen" via config/coalitions.csv; bootstrap deterministic.
- Live DB backup before WP 1–17 load: data/btvocab.sqlite.bak-pre-wp1-17 (delete when happy).
- [x] ed8 emotions implemented (src/emotion.rs, metrics_emotion, EMOTION_VERSION 2; config/ed8.yml shipped, CC0; courtesy terms excluded via config/ed8_exclude.txt); website group "Emotionen" + explainer; results in docs/factcheck-emotion.md. Next: §1c topic × emotion (needs CAP topic coding → LLM key) and §1b validation. Original note: dictionary downloaded to data/ed8/ed8.yml (CC0, Dataverse doi:10.7910/DVN/C9SAIX, file id 6193602). Format: full inflected lowercase forms, no wildcards; authors compound negators (nicht/nichts/kein/keine/keinen + next token) so negated terms don't count; denominator = all tokens.

## LLM via OpenRouter (user 2026-11-29: OpenRouter, free Nemotron 3 Ultra default, slow-but-completes, manual test model for quality comparison incl. cost estimates)
- [x] src/llm.rs (client: pacing, 429 → wait until reset incl. daily quota, transient retries, Fatal on 401/402/400/404), src/llmjobs.rs (tasks topic/emotion, llm_label/llm_fail/llm_usage/emo_sample tables, batch halving + JSON salvage, compare with Cohen's κ, cost/duration estimates from measured tokens × live prices, topic × emotion analysis), CLI `llm {topics,emotions,run,compare,cost,status}`, `topic-emotion`; key in data/openrouter_api_key.txt (user set it).
- Default model id: nvidia/nemotron-3-ultra-550b-a55b:free (free variant: no response_format → JSON parsed from text). ~110 s per 25-title request; output ~290 tokens/title incl. hidden reasoning.
- Manual review (me) of v1 labels: topics ≈ 98 % right (94 % strict; budget "Einzelplan" titles inconsistent), emotions ≈ 87 % acceptable (over-labels neutral sentences); ed8 dictionary ≈ 60 % on the same sentences. → prompt v2 (budget rule; "clearly expressed" rule).
- [x] Website page #/emotionen (topic-adjusted emotion, topic × party heatmap); appears when data/topic_emotion.json exists (export writes it once topics are labelled).
- [ ] User: install deploy/systemd/btvocab-llm.service (auto-mode blocked me from installing it): `ln -s ~/projects/btvocab/deploy/systemd/btvocab-llm.service ~/.config/systemd/user/ && systemctl --user daemon-reload && systemctl --user start btvocab-llm`.

## Fact-check plan + pilot (2026-11-30, user request)
- [x] docs/factcheck-plan.md: Tier A/B/C architecture, fact density, pooled government vs opposition comparison (bloc by coalition on the speech date; stratified random review sample for any aggregate), milestones, decisions.
- [x] `btvocab claims pilot|estimate` (src/claims.rs): 14 fixed speeches × gemini-2.5-flash, reasoning low and none → 28 requests, $0.18 billed. none: 7.8 claims/1k words, $132 for WP 18–21 (≈ 7 h), $0.95/month; low: 17.9/1k, $863. Prompt ≈ 404 + 1.60 tokens/word. llm.rs now records reasoning tokens + exact cost (usage.include).
- [x] Preview page `#/faktencheck` (web/factcheck.js, not in nav): density by party, gov vs opp pooled, verdict badges on FICTIONAL examples only, real pilot claims all "Ungeprüft", review-queue prototype (localStorage + CSV), cost table, caveats. export copies data/claims_pilot.json → factcheck_pilot.json.
- Sebi 2026-11-30: named verdicts OK (personal-interest site) with KI-Hinweis (done); no Google FactCheck API key (Tier A via outlet feeds + ClaimReview JSON-LD); page in nav (done); model/backend after tests.
- [x] `claude -p` backend (src/claudecli.rs; `claims cli --batch N`, `claims verify`): Haiku 5.5 on subscription works; 5 speeches/call recommended (1/call = 3–4 turns, 6× tokens; 14/call loses claims). Tier C web-search suggestions: 2/6 methodically wrong → research aid only. Details docs/factcheck-plan.md §10.
- [x] Sebi: gov vs opposition pooled on all pages where sensible → `SummaryOptions.by_bloc` (bloc SQL from config/coalitions.csv, `interactions::bloc_sql`, tested against `bloc_on`); export adds `blocs` to summary.json / words.json / interactions.json and `adjusted_blocs` to topic_emotion.json; website: Überblick insight, Kennzahlen trend + table, Wörter "oder gepoolt", Zwischenrufe 2×2, Emotionen dot plots, Methode text.
- [x] Sebi: `claims check` (check v2: reputation tiers, speech-date rule, self-critical confidence %) on all 75 pilot claims via claude -p Haiku: ≈ 40k input tokens/claim, $2.68 equiv.; 3 AI "widerlegt" all doubtful → humans only. Plan §10.
- [x] Check prompt iterations v3–v8 + independent audit (`claims audit`, src/claimaudit.rs: fetch sources, find value/verbatim quote, rubric + audited confidence, calibration). Robust: v3+ no premature "widerlegt", quotes 89–95 % genuine; evidence differences v3–v8 within run-to-run noise (v5 vs identical replicate v8: 76 % vs 58 %). Model confidence did not inflate (52–58 %). Choice: v4 prompt, one claim per call (= v5). Plan §11.
- [x] Alpha set `latest:3` extracted (Haiku batch5, 15 speeches, 121 claims); check v5 running (first run hit the 5-hour subscription limit after 22 claims; resumable). Then `claims alpha` → data/factcheck_alpha.json → page section "Neueste geprüfte Aussagen je Fraktion" (replaces the fictional examples).
- [x] Extraction prompt v2 (`--prompt-version 2`; repetition loop fixed + `dedupe()`); gold set exported (data/gold/label.html, 30 speeches, blind); Gemini v1+v2 on gold stored. Sebi: label, export to data/gold/gold_labels.csv, then `claims gold-eval`.
- [x] Sonnet subagent: docs/decision-models.md (fast cheap models; prices verified from OpenRouter, quality not).
- [x] Alpha check done (100 calls); spot check found 4/5 "widerlegt" caused by extraction drift → faithfulness gate `claims faithful` (Haiku, no tools, $0.03); 28 claims shown on #/faktencheck, warnings for failed ones. Plan §12.
- [ ] Spec: docs/nightly-factcheck-spec.md (night runner via claude -p, 01–10 h, configurable budget, queue, local admin page with progress + review sorted by confidence asc). Decisions made (§10); next: phase 0 (gold labels, date rule).
- [ ] Implementation plan: docs/nightly-implementation-plan.md (M1 plumbing → M2 per-job refactor → M3 queue → M4 runner → M5 systemd → M6 calibration → M7/M8 admin). Sebi 2026-11-30: calibrate before phase 0 = yes; speed additions §0a: extraction v3 compact output (sentence ids instead of quotes, ≈ 2× cheaper, scored in gold-eval), adaptive calibration, --jobs auto, M9 check reuse, M10 max-turns A/B.
- [x] M1 (claudecli LimitHit + parse_limit, model_ids, version(), busy_timeout, tests/fake-claude.sh + 12 tests) and M2 (claims::Pipeline, JobUsage, extract_job/faith_job/check_job; batch commands are wrappers and stop on LimitHit; alpha regression byte-identical except timestamp). Shared test env lock: claudecli::tests::ENV_LOCK. Next: M3 queue.
- [x] M4 runner (src/nightrun.rs; `night run [--until] [--budget] [--weekly-cap] [--no-pause] [--dry-run]`; Clock/ActiveProbe/Executor traits, 16 tests). Live 2026-11-30: pause detected this session; single SIGTERM → 'shutdown'; real run $0.05 budget → 6 calls, 30 speeches extracted, stop 'budget', 0 failures. Killed runs closed as 'killed' at next start. Parallel jobs (--jobs 2/auto) NOT implemented yet (sequential only) — add when calibration shows budget > ≈ $20/night.
- [x] M5 files: deploy/systemd/btvocab-night.{service,timer} (01:00 system time = UTC on this machine; KillMode=mixed), update.sh runs `claims enqueue`.
- [ ] Sebi: install the night timer: `ln -s ~/projects/btvocab/deploy/systemd/btvocab-night.{service,timer} ~/.config/systemd/user/ && systemctl --user daemon-reload && systemctl --user enable --now btvocab-night.timer`. Then `systemctl --user daemon-reload` (update timer changed too).
- [x] Sebi 2026-11-30: window in German time → runner clock Europe/Berlin (const NIGHT_TZ, env BTVOCAB_TZ), both timers `… Europe/Berlin`.
- [x] M6 logic: adaptive calibration after each *scheduled* run (no flag overrides): stop 'budget' w/o hold → budget & weekly cap ×1.5 (cap ≤ weekly_ceiling 150); 'limit' → budget = 75 % of the night's spend, weekly cap scaled alike, hold 3 nights (night_config.calib_hold); `night config --freeze` stops it. Logged in night_config_log (reason text).
- Backlog correction: 61,896 eligible speeches / 41M words (spec said 125k / 84M — Zenodo+XML double count).
- [x] M3 (src/nightly.rs): job/night_run/night_config(+log)/check_target/sample_claim/night_request tables, version tags, `claims enqueue [--speech]` (P1–P4 + sample walk, idempotent; 1 s on the real DB: 61.9k eligible speeches → 61.9k extract jobs), `next_task` with check share/spillover, complete/fail/release/reset_stale/requeue, `night status [--json]`, `night config`, `night requeue`; 15 tests. Next: M4 runner (`night run`).
- [x] Date rule (Sebi 2026-11-30): verdict = truth for the claim's reference period with the best data available today (later publications allowed) + "damals belegbar" (known_at_speech ja/nein/unklar). Check prompt v9 (= v7 + date rule, `ref_period` passed from the extraction, fields ref_period / known_at_speech); audit counts later sources as evidence from v9. Pilot dev set (33 numeric claims, haiku): verdicts identical in distribution to v8 (ungenau 21, n.p. 8, bestätigt 4), evidence 70 % (v8 70 %, v5 79 %), audited conf 45 %; known_at_speech ja 14 / nein 1 / unklar 18 ("unklar" hidden on the public page). Night pipeline switched to check v9 (c9-haiku-x3).
- [ ] Next: prompt v2 + 30 hand-labelled speeches → choose backend (Gemini none vs Haiku batch5), then full WP 18–21 extraction (resumable, daily slices if via subscription).

- M7 done (2026-11-30): `btvocab admin` local admin page (src/admin.rs, web/admin/): progress, nights, queue, quality, config form, manual requests. Review view = M8.
- M8 done (2026-11-30): admin `#/review` (src/review.rs, web/admin/review.js: cards with speech context, 4 sorts + filters, keys b/k/e/n/s, j/p), `claim_review` table, AI-vs-human agreement in the quality panel; `claims alpha` merges reviews (Von Menschen geprüft / Unbestätigt – KI-Vorschlag, corrections keep the AI suggestion, bad_extraction hidden); web/factcheck.js renders them. Contract in docs/website.md.
- [x] `claims alpha --night-config` (versions from night_config; reproduces current alpha 116 checked / 28 shown); update.sh runs it daily so reviews reach the site with the next build. Next: phase 0 (Sebi: gold labels; me: extraction v3 compact output + check v9 after the date-rule decision).
- [x] Extraction prompt v3 (numbered sentences, compact `{s,c,t,p}` output, `q` rebuilt from the text; `--prompt-version 3`, gold-eval uses exact sentence numbers). Gold set, haiku batch 5: output −39 %, cost −22 %, time −35 %, 190 vs 166 claims. Switch via `night config --extract-prompt 3` only after gold-eval (needs Sebi's labels).

## Next
- [ ] Historical WP 1–17: implement docs/historical.md plan (oldtext.rs segmenter, validate on WP 18 archive text vs WP 18 XML)
- [ ] Historical WPs 1–17: plan in docs/historical.md (structured XML exists for WP 18 on dserver → fetched, 245 protocols). Archives pp01–pp18 downloaded (data/raw/archive, 582 MB). Old notes: `fetch --archive` downloads pp01..pp18.zip from opendata list (`https://www.bundestag.de/ajax/filterlist/de/services/opendata/488214-488214?limit=50&noFilterSet=true`, hrefs `resource/blob/<id>/ppNN.zip`); old format = plain text in one tag → needs text-based speaker segmentation (Zenodo has WP18 speeches; WP1–17 only full protocols). Plan the parser as a second `ProtocolSource`.
- [ ] Topic control (needs TOP from XML), rarity score, rhetorical markers (TOML word lists)

## Decisions
- User 2026-11-29: (1) use the PUBLIC DIP key with automated updates; (2) installing deps is fine if secure; (3) fetch WP 19–21 now, design for as far back as possible (era comparisons).
- DIP key resolution: env DIP_API_KEY → cache data/dip_api_key.txt → extract from `https://search.dip.bundestag.de/api/v1/openapi.yaml` (ApiKeyHeader example = current public key; matches help page "gültig bis Ende Mai 2027": R2BZaee.…). On 401: refresh once from openapi.yaml. Do NOT use the website's internal `portalApiKey` from dip-config.js.
- XML URLs: `https://dserver.bundestag.de/btp/{WW}/{WW}{NNN}.xml` (WP 19+). Newest sessions have PDF before XML (status 'no_xml_yet', retry next run).
- GitHub repo created by user: origin git@github.com:ItsSebis/btvocab.git (PUBLIC, default branch main (renamed by user from master)). Pushed; push to `main` after each milestone.
- Party comparison population (default): role_kind IS NULL or 'regierung' (exclude bundesrat/chair/other), chair_suspect = 0, text tokens >= 50. Government speeches reported also separately (is_government = role_kind='regierung').
- Government speakers (fraktion NA, role set): `party` = most frequent fraktion of same `redner_id` in same WP, else any WP, else `Regierung (ohne Fraktion)`. `is_government` flag kept.
- Chair-text leakage (~1.4%, flagged `chair_suspect`) accepted for prototype; fix comes with own XML parser.
- Source token counts are NOT used for metrics.
- [x] Gold eval (Sebi labelled 30 speeches / 1,191 sentences / 269 checkable): v3 haiku b5 P 83 % R 64 % F1 0.72 > v2 0.63 > gemini v1 0.62 → night pipeline on extraction v3.
- [x] Night status/ETA/admin count only jobs of the current pipeline versions; old-version jobs (61.8k x1 from the initial config default) are listed as stale, kept for a switch back, never run.
- [x] busy_timeout 10 s → 5 min: a manual update.sh (metrics recompute) locked out a check run; the 07:30 update falls inside the night window.
- Next: watch the first real nights (calibration), then M9 check reuse after ≈ 2,000 extracted speeches, M10 max-turns A/B; parallel jobs only if calibration shows > $20/night.
- [x] M9 check reuse (src/reuse.rs): fingerprint = numbers + reference period ("aktuell"/empty → speech month) + content-word stems (Jaccard ≥ 0.5 with numbers, ≥ 0.8 without; units/"Deutschland" are stopwords). Before a check call, a trusted earlier check of the same claim (other speech, not a copy, verdict ≠ nicht prüfbar, audited ≥ reuse_gate 60 with evidence, or human confirm/correct) is copied at $0 (`claim_check.reused_from`, audit copied, "damals belegbar" re-derived from the dates). Reviews of the donor carry over to copies (not bad_extraction/skip). Config `reuse_checks` (default on), `reuse_gate`; runner backfills fingerprints at start; status/admin show reused vs own and $ saved. `claims dupes` measures the repeat rate: 0 of 190 claims on the 30 x3 speeches so far — re-measure after ≈ 2,000 speeches; if < 10 %, it costs nothing to leave on.
- [x] Admin page on the local network (Sebi: VM, password set on first access): binds 0.0.0.0 by default; src/adminauth.rs — Argon2id hash in `admin_auth`, first-access setup needs a one-time code printed to the console/journal (so nobody else on the LAN sets it first), session cookie HttpOnly + SameSite=Strict (30 days, in memory), 5 failures / 10 min → 429; `--reset-password`; Host guard now accepts IP addresses, localhost and `--allow-host` names (DNS rebinding still blocked); login page /login. deploy/systemd/btvocab-admin.service. Plain HTTP: fine on a home LAN.
- [x] Admin page live (Sebi 2026-11-30): manual start/stop (POST /api/start {until, budget, no_pause} → transient systemd user unit `btvocab-night-manual-*`, survives admin restarts; /api/stop = SIGTERM, current job finishes), window start configurable (`start_hhmm`, admin form + `night config --start`; timer now every 5 min with `night run --scheduled`: inside start–until, no live runner, no scheduled run yet in this window; windows may cross midnight), live panel (GET /api/live, 2 s while running: run budget/time bars, current job vs median duration, done per step) and live ETAs per step (live rate from this run with pauses removed, else median × time share; nights = max(time, budget) with night budget ≤ weekly cap/7; within-run clock time). night_run records pid/manual/budget/until_at; a second runner refuses to start beside a live one. `night live` prints the JSON. Fix: systemd units have no ~/.local/bin in PATH → `claude` is now also looked up there (the scheduled night run would have failed tonight). Also `night config --reuse-checks on|off --reuse-gate N`.
- [x] M10 decided without an A/B run (data of 280 existing checks, plan §M10): a max-turns cap could save ≤ 6 % at 12 turns (criterion ≥ 25 %), long checks are not worse, and `--max-turns` is no hard cap with structured output; numeric-first gives no better yield (34 % vs 30 % shown, $0.19 vs $0.21 per shown claim). Both rejected. Remaining speed lever: parallel jobs once calibration shows > $20/night.

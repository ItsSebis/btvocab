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

## In progress
- (none) — waiting for user decisions on Phase 1 (see Next)

## Next
- [ ] **Phase 1 (needs user input)**: DIP API key (`DIP_API_KEY`; public key from dip.bundestag.de or personal key), confirm `ureq` + `quick-xml` deps. Then: download & read DTD (WP19+), `fetch` (DIP discovery → XML into data/raw, incremental via f.aktualisiert.start), `parse` (XML → speech/comment with source 'bt-xml', drop chair paragraphs), validate vs Zenodo by `rede_id` on 2–3 sessions.
- [ ] Topic control (needs TOP from XML), rarity score, rhetorical markers (TOML word lists)

## Decisions
- Party comparison population (default): role_kind IS NULL or 'regierung' (exclude bundesrat/chair/other), chair_suspect = 0, text tokens >= 50. Government speeches reported also separately (is_government = role_kind='regierung').
- Government speakers (fraktion NA, role set): `party` = most frequent fraktion of same `redner_id` in same WP, else any WP, else `Regierung (ohne Fraktion)`. `is_government` flag kept.
- Chair-text leakage (~1.4%, flagged `chair_suspect`) accepted for prototype; fix comes with own XML parser.
- Source token counts are NOT used for metrics.

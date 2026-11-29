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
- [x] `text.rs` + `metrics.rs` (sonnet subagent, merged): words, sentences, syllables, Stemmer, ttr, mtld, hdd, readability, speech_metrics

## In progress
- [ ] syllable heuristic fix (hiatus: Steuer, Bauer, Abgeordnete undercounted) — main session
- [ ] `analyze` command

## Next
- [ ] `analyze`: compute per-speech metrics into `metrics` table + `metrics.csv`; party summary table (per-speech mean/median + per-speaker aggregation), WP 20–21 default, min-token filter
- [ ] Milestone 2: log-odds distinctive words, speaker bootstrap CIs

## Decisions
- Party comparison population (default): role_kind IS NULL or 'regierung' (exclude bundesrat/chair/other), chair_suspect = 0, text tokens >= 50. Government speeches reported also separately (is_government = role_kind='regierung').
- Government speakers (fraktion NA, role set): `party` = most frequent fraktion of same `redner_id` in same WP, else any WP, else `Regierung (ohne Fraktion)`. `is_government` flag kept.
- Chair-text leakage (~0.8%) accepted for prototype; fix comes with own XML parser.
- Source token counts are NOT used for metrics.

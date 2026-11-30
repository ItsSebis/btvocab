# btvocab

A thin, lightweight Rust CLI that imports German Bundestag plenary speeches and compares parties (Fraktionen) on **vocabulary quantity and quality**: lexical diversity, readability, distinctive words, an applause/heckle interaction matrix from the transcript comments, and (planned) rarity and rhetorical markers.

> **Status:** All commands implemented. Primary source: official Bundestag XML for WP 18–21 (2013–today, `fetch` + `parse`), validated against the Zenodo CPP-BT corpus. Historical WPs 1–17 (1949–2013) are planned: see [docs/historical.md](docs/historical.md). See [PLAN.md](PLAN.md) for the research notes and [PROGRESS.md](PROGRESS.md) for the log.

This is a descriptive-linguistics tool. A "vocabulary quality" score describes a *text*, not the intelligence of a person or the merit of a party's politics (see [Caveats](#caveats)).

## Quick start

```sh
cargo build --release
./target/release/btvocab fetch                   # DIP discovery + official XML, WP 19–21 (default); incremental
./target/release/btvocab fetch --wahlperiode 18  # WP 18 too (structured XML exists from WP 18)
./target/release/btvocab parse                   # XML → speeches/comments in data/btvocab.sqlite; incremental
./target/release/btvocab analyze --wahlperiode 18-21
./target/release/btvocab analyze --wahlperiode 18-21 --exclude-government
./target/release/btvocab words
./target/release/btvocab interactions
./target/release/btvocab report --wahlperiode 18-21   # → data/report.html
```

`fetch` needs no setup: it uses the public DIP API key, read from the official OpenAPI spec and
refreshed automatically when the API rejects a cached key (override with `DIP_API_KEY`).
Re-running `fetch` + `parse` only downloads/parses protocols that changed. The newest session
usually has a PDF before its XML; it is retried on the next run.

Optional cross-check / fallback source — the Zenodo CPP-BT snapshot (WP 18–21 up to 2026-01-15):

```sh
mkdir -p data/zenodo
curl -L -o data/zenodo/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip \
  "https://zenodo.org/api/records/18177196/files/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip/content"
./target/release/btvocab import-zenodo data/zenodo/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip
```

When both sources contain a speech (same `rede_id`), the analysis uses the XML version.

Both `analyze` runs write `data/summary.csv` by default; pass `--out` to keep both.

Outputs (all under `data/`, which is gitignored):

- `data/raw/xml/WW/WWNNN.xml`: downloaded protocols; `data/btvocab.sqlite`: protocols, speeches, comments, quotes and per-speech metrics (a rebuildable cache).
- `data/summary.csv`: per Wahlperiode × party summary with speaker-bootstrap CIs.
- `data/distinctive_words.csv`: top distinctive words per party and direction.
- `data/interactions.csv`: interjection events per (WP, kind, reacting party, speaker's party).
- `data/report.html`: single-file report, light/dark, no JavaScript.

### Subcommands

Global option: `--data-dir <DIR>` (default `data`).

| Command | Purpose | Main options (defaults) |
|---|---|---|
| `fetch` | DIP discovery + XML download (incremental); `--archive` downloads whole-WP text archives (ppNN.zip) for WP 1–18 | `--wahlperiode` (19-21), `--force`, `--jobs` (4), `--archive` |
| `parse` | Official XML → speeches (main speaker only; chair/Zwischenfragen split off), comments, quotes, agenda item | `--force` |
| `import-zenodo <FILE>` | Import the Zenodo `Reden_Gesamt` CSV (zipped or plain) | `--min-wahlperiode` (18) |
| `analyze` | Per-speech metrics into SQLite; party summary CSV | `--wahlperiode` (20-21), `--out`, `--min-tokens` (50), `--exclude-government`, `--min-speakers` (5), `--bootstrap` (1000) |
| `words` | Distinctive words per party (log-odds vs. other parties) | `--wahlperiode` (20-21), `--out`, `--top` (100), `--show` (20), `--min-count` (50), `--prior-scale` (10000), `--min-tokens` (50), `--exclude-government` |
| `interactions` | Party × party applause / heckle / laughter matrices (per 100 speeches of the speaker's party) | `--wahlperiode` (20-21), `--out`, `--show` (applause,heckle), `--min-speeches` (100) |
| `report` | Self-contained HTML report (dot plots with CIs, summary table, distinctive words, heatmaps) | `--out`, `--wahlperiode` (20-21), `--exclude-government` |
| `export` | Website data (JSON + CSV) into `build/site/data` | `--out`, `--wahlperiode` (1-21), `--bootstrap` |
| `llm topics` / `llm emotions` / `llm run` | LLM labelling via OpenRouter (agenda titles → policy topics; emotion validation sample). Slow but unattended: waits through rate limits, resumes, retries | `--model` (free `nvidia/nemotron-3-ultra-550b-a55b:free`), `--limit`, `--min-interval` (4 s), `--reasoning` (low) |
| `llm compare` | Label the same items with another model; agreement (Cohen's κ) with the default model and the ed8 dictionary; cost and duration estimates for both | `--task topics\|emotions`, `--model <other>`, `--n` (200), `--no-run` |
| `llm cost` / `llm status` | Cost/duration estimate for a model (full job + monthly updates, from measured tokens and live OpenRouter prices); progress per task and model | `--model`, `--task` |
| `claims pilot` / `claims estimate` | Fact-check pilot: LLM extraction of checkable claims from a fixed sample of 14 speeches; exact tokens/cost per request; extrapolation to the corpus → `data/claims_pilot.json` (website preview `#/faktencheck`). Plan: [docs/factcheck-plan.md](docs/factcheck-plan.md) | `--model`, `--reasoning` (low), `--concurrency` (8), `--limit` |
| `claims cli` / `claims verify` | Same pilot via the Claude Code CLI (`claude -p`, Claude subscription), several speeches per call; `verify` = AI verdict suggestions with web search (review aid only) | `--cli-model` (haiku), `--batch` (5), `--n` (6) |
| `topic-emotion` | ed8 emotion rates per party relative to the average speech on the same topic | `--wahlperiode` (18-21), `--model` |

**LLM setup:** put an OpenRouter key into `data/openrouter_api_key.txt` (or `OPENROUTER_API_KEY`). The free
default model needs a key too; free models allow 20 requests/min and 50 requests/day (1,000/day once
≥ $10 of credits were bought). For unattended runs install `deploy/systemd/btvocab-llm.service`
(`deploy/update.sh` starts it after each update when a key is present).

## Methodology (current)

- **Population:** `chair_suspect = 0` and at least 50 word tokens. Roles Bundesrat, chair and other are excluded; government speeches are included by default (`--exclude-government` keeps MPs only). Non-party groups (`Regierung (ohne Fraktion)`, `sonstige`, `Bundesrat`, `Präsidium`, `parteilos`) never enter the comparison.
- **Party:** the Fraktion as given in the source. Fraktion-less government speakers are assigned from the curated `config/speaker_parties.csv`, else from the same speaker's Fraktion in the same WP (then any WP).
- **Tokens:** lowercased word forms for the word analysis; gendered forms such as "Bürger/-innen" are kept as one token. Lexical metrics run on Snowball-German stems (`rust-stemmers`).
- **Lexical diversity:** MTLD with threshold 0.72 (forward and backward pass averaged) and HD-D with sample size 42.
- **Readability:** Flesch-Amstad (German) and Erste Wiener Sachtextformel, with a heuristic German syllable counter (diphthong-aware).
- **Aggregation:** speaker-level means, so each speaker weighs equally; 95% CIs from a speaker-cluster bootstrap (1000 resamples).
- **Distinctive words:** weighted log-odds with an informative Dirichlet prior (Monroe et al. 2008; Fightin' Words). Each party is compared with the other parties of the same WP; the prior is WP-pooled counts (α₀ = 10,000); words need a combined count of at least 50.

## First results (WP 18–21, official XML, sessions up to 2026-11-26)

Speaker-level means with 95% speaker-bootstrap CIs (`data/summary.csv`); groups with fewer than 5 speakers omitted. All speeches ≥ 50 tokens incl. government speeches.

| WP | Party | Speeches | Speakers | MTLD [95% CI] | Flesch-DE | Gov. share |
|---|---|---|---|---|---|---|
| 18 | BÜNDNIS 90/DIE GRÜNEN | 3244 | 65 | 108.1 [105.0, 111.2] | 49.0 | 0% |
| 18 | CDU/CSU | 6631 | 325 | 109.2 [107.8, 110.7] | 45.0 | 13% |
| 18 | DIE LINKE | 2926 | 65 | 114.7 [111.9, 117.5] | 47.2 | 0% |
| 18 | SPD | 5234 | 203 | 109.8 [108.2, 111.4] | 45.5 | 15% |
| 19 | AfD | 3432 | 92 | 118.4 [115.7, 121.5] | 48.1 | 0% |
| 19 | BÜNDNIS 90/DIE GRÜNEN | 2977 | 72 | 107.1 [104.1, 110.1] | 49.6 | 0% |
| 19 | CDU/CSU | 8082 | 266 | 105.8 [104.3, 107.6] | 47.5 | 22% |
| 19 | DIE LINKE | 2807 | 70 | 114.5 [110.9, 118.3] | 48.3 | 0% |
| 19 | FDP | 3208 | 87 | 110.2 [107.2, 113.1] | 48.2 | 0% |
| 19 | SPD | 5670 | 172 | 104.7 [102.6, 106.8] | 47.8 | 21% |
| 19 | fraktionslos | 203 | 6 | 98.7 [77.7, 116.9] | 56.4 | 0% |
| 20 | AfD | 2992 | 80 | 119.7 [115.8, 123.8] | 49.2 | 0% |
| 20 | BSW | 152 | 10 | 113.5 [104.3, 121.6] | 53.4 | 0% |
| 20 | BÜNDNIS 90/DIE GRÜNEN | 4450 | 123 | 103.2 [100.9, 105.5] | 48.8 | 22% |
| 20 | CDU/CSU | 5654 | 201 | 107.7 [105.7, 109.8] | 49.4 | 0% |
| 20 | DIE LINKE | 1859 | 42 | 119.2 [115.0, 123.6] | 49.7 | 0% |
| 20 | FDP | 3566 | 97 | 106.7 [104.1, 109.3] | 47.4 | 20% |
| 20 | SPD | 6693 | 226 | 104.2 [102.6, 106.1] | 48.3 | 24% |
| 20 | fraktionslos | 489 | 41 | 111.5 [103.9, 119.4] | 52.1 | 0% |
| 21 | AfD | 2895 | 150 | 123.5 [120.6, 126.5] | 49.4 | 0% |
| 21 | BÜNDNIS 90/DIE GRÜNEN | 1991 | 87 | 104.6 [101.9, 107.2] | 51.7 | 0% |
| 21 | CDU/CSU | 4342 | 210 | 105.7 [103.5, 107.9] | 48.8 | 28% |
| 21 | DIE LINKE | 1481 | 63 | 117.3 [112.8, 122.0] | 50.6 | 0% |
| 21 | SPD | 2834 | 120 | 104.3 [101.5, 107.3] | 49.6 | 27% |

Top 8 over-represented words per party in WP 21 (`data/distinctive_words.csv`, lowercased):

- **AfD:** bürger, deutschland, cdu, sie, regierung, alternative, grünen, herren
- **BÜNDNIS 90/DIE GRÜNEN:** sie, menschen, grüne, jetzt, doch, wirklich, klimakrise, reiche
- **CDU/CSU:** wir, auch, ich, geehrten, deswegen, europäischen, kolleginnen, uns
- **DIE LINKE:** sie, linke, menschen, endlich, doch, konzerne, aufrüstung, statt
- **SPD:** wir, kolleginnen, ich, dass, kollegen, auch, wichtig, liebe
- **fraktionslos:** norden, minderheiten, moin, marschbahn, schleswig, holstein, vielen, dänemark

Descriptive observations: AfD and DIE LINKE show the highest lexical diversity in WP 19–21; in WP 18 DIE LINKE is highest while the Greens (also in opposition) are level with the governing parties, so opposition status alone does not explain the gap. Readability differences between parties are small; all parties score lower (harder) in WP 18. Government/opposition roles and agenda topics confound these comparisons (see [Caveats](#caveats)).

## Data sources

| Source | Use | Notes |
|---|---|---|
| **Zenodo CPP-BT** ([10.5281/zenodo.18177196](https://zenodo.org/records/18177196)) | Phase 0 prototype, cross-check | All protocols WP 1–21; the speech-level file `Reden_Gesamt` covers WP 18–21 (78,188 speeches) with speaker/Fraktion/role. CC0. Snapshot (Jan 2026). `Reden_Gesamt`: ~118 MB zipped CSV or ~188 MB Parquet. Notes in [docs/zenodo-cpp-bt.md](docs/zenodo-cpp-bt.md). |
| **Bundestag Open Data XML** ([bundestag.de/services/opendata](https://www.bundestag.de/services/opendata)) | Phase 1 text source | Structured speaker markup from WP 19 ([DTD](https://www.bundestag.de/resource/blob/575720/dbtplenarprotokoll.dtd)). Download tables are JS-rendered. |
| **DIP API** (`https://search.dip.bundestag.de/api/v1`) | Discovery + incremental sync | Needs an API key in env var `DIP_API_KEY` (never hardcoded). Max 25 concurrent requests; cursor paging. Commercial use requires attribution to dip.bundestag.de. |

## Design

Single binary, no async runtime, no DB server. Crates (from `Cargo.toml`): `clap`, `csv`, `zip` (deflate only), `rusqlite` (bundled), `rust-stemmers` (Snowball German), `unicode-segmentation`, `rayon`, `rand`, `anyhow`. Planned for Phase 1: `ureq` (rustls) for DIP sync and `quick-xml` for the official XML. Output: SQLite plus CSV, and one self-contained HTML report (inline SVG, no JS).

## Roadmap

1. ~~`import-zenodo` + `analyze` (MTLD, readability) on WP 20–21 → first party comparison table.~~ Done.
2. ~~Log-odds distinctive words + speaker-bootstrap CIs.~~ Done.
3. ~~Official XML parser + DIP sync, validated against Zenodo.~~ Done: 100% `rede_id` overlap with Zenodo, 99.998% party agreement, chair-text leakage eliminated, +7,990 newer WP 21 speeches.
6. Historical WPs 1–17 from the plain-text archives (plan: [docs/historical.md](docs/historical.md)).
4. ~~Comments / applause matrix.~~ Done (0.4% of interjection events unclassified).
5. ~~HTML report + methodology & caveats.~~ Done (first version).

## Caveats

- **Government vs opposition** roles confound party comparisons (ministers speak differently; roles change between WPs).
- **Transcripts are edited** and cleaned, so fillers/disfluencies can't be measured; this is written-up spoken language.
- **Prepared vs spontaneous:** short interventions and questions behave differently; speeches under 50 tokens are excluded from the comparison.
- **Ghostwriting:** scores measure the text, not the MP. Don't rank individuals as "smarter".
- **Small groups** (BSW, fraktionslos) have large variance. CIs are in `summary.csv`; the console hides groups below 5 speakers.
- **Length and topic bias:** MTLD and HD-D reduce length bias (see data-quality notes below). Topic is not yet controlled: the Zenodo file has no agenda-item (TOP) field.
- **Party label drift:** Fraktion names are taken as given in the source; members who switch Fraktion are handled per speech. Fraktion-less government speakers are mapped per speaker.

Known data-quality issues:

- **Chair-text leakage (Zenodo only):** about 1.4% of Zenodo speeches contain chair procedure text; they are flagged `chair_suspect` and excluded. The XML parser keeps only the main speaker's paragraphs, so XML speeches don't have this problem.
- **Upstream XML errors** are handled: a mislabelled file (`18020.xml` contains session 21 — skipped, Zenodo used for that session), duplicated speaker blocks (\"SPDSPD\"), role text in name fields.
- **Party mapping is per speaker, not per date:** e.g. Wissing left the FDP on 2024-11-26.
- **MTLD is mildly length-dependent:** an inverted U, with medians of 95–110 across length bins. The party gap (AfD and DIE LINKE about 120 vs. SPD, Grüne and Union about 104) is larger than this effect.

## License / data

Zenodo CPP-BT corpus is CC0 (Sean Fobbe). Bundestag protocols are official works; DIP data is free, with attribution required for commercial use.

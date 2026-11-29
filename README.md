# btvocab

A thin, lightweight Rust CLI that imports German Bundestag plenary speeches and compares parties (Fraktionen) on **vocabulary quantity and quality**: lexical diversity, readability, distinctive words, an applause/heckle interaction matrix from the transcript comments, and (planned) rarity and rhetorical markers.

> **Status:** Phase 0 prototype working: `import-zenodo`, `analyze`, `words`, `interactions` and `report` implemented; `fetch` and `parse` (official XML, Phase 1) still stubs. See [PLAN.md](PLAN.md) for the research notes and [PROGRESS.md](PROGRESS.md) for the log.

This is a descriptive-linguistics tool. A "vocabulary quality" score describes a *text*, not the intelligence of a person or the merit of a party's politics (see [Caveats](#caveats)).

## Quick start

```sh
mkdir -p data/zenodo
curl -L -o data/zenodo/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip \
  "https://zenodo.org/api/records/18177196/files/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip/content"
cargo build --release
./target/release/btvocab import-zenodo data/zenodo/CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip
./target/release/btvocab analyze
./target/release/btvocab analyze --exclude-government
./target/release/btvocab words
./target/release/btvocab interactions
./target/release/btvocab report   # → data/report.html
```

The zip is about 118 MB. Both `analyze` runs write `data/summary.csv` by default; pass `--out` to keep both.

Outputs (all under `data/`, which is gitignored):

- `data/btvocab.sqlite`: imported speeches, comments, quotes and per-speech metrics.
- `data/summary.csv`: per Wahlperiode × party summary with speaker-bootstrap CIs.
- `data/distinctive_words.csv`: top distinctive words per party and direction.
- `data/interactions.csv`: interjection events per (WP, kind, reacting party, speaker's party).
- `data/report.html`: single-file report, light/dark, no JavaScript.

### Subcommands

Global option: `--data-dir <DIR>` (default `data`).

| Command | Purpose | Main options (defaults) |
|---|---|---|
| `import-zenodo <FILE>` | Import the Zenodo `Reden_Gesamt` CSV (zipped or plain) | `--min-wahlperiode` (18) |
| `analyze` | Per-speech metrics into SQLite; party summary CSV | `--wahlperiode` (20,21), `--out`, `--min-tokens` (50), `--exclude-government`, `--min-speakers` (5), `--bootstrap` (1000) |
| `words` | Distinctive words per party (log-odds vs. other parties) | `--wahlperiode` (20,21), `--out`, `--top` (100), `--show` (20), `--min-count` (50), `--prior-scale` (10000), `--min-tokens` (50), `--exclude-government` |
| `interactions` | Party × party applause / heckle / laughter matrices (per 100 speeches of the speaker's party) | `--wahlperiode` (20,21), `--out`, `--show` (applause,heckle), `--min-speeches` (100) |
| `report` | Self-contained HTML report (dot plots with CIs, summary table, distinctive words, heatmaps) | `--out`, `--wahlperiode` (20,21), `--exclude-government` |
| `fetch`, `parse` | Stubs (Phase 1) | — |

## Methodology (current)

- **Population:** `chair_suspect = 0` and at least 50 word tokens. Roles Bundesrat, chair and other are excluded; government speeches are included by default (`--exclude-government` keeps MPs only). Non-party groups (`Regierung (ohne Fraktion)`, `sonstige`, `Bundesrat`, `Präsidium`, `parteilos`) never enter the comparison.
- **Party:** the Fraktion as given in the source. Fraktion-less government speakers are assigned from the curated `config/speaker_parties.csv`, else from the same speaker's Fraktion in the same WP (then any WP).
- **Tokens:** lowercased word forms for the word analysis; gendered forms such as "Bürger/-innen" are kept as one token. Lexical metrics run on Snowball-German stems (`rust-stemmers`).
- **Lexical diversity:** MTLD with threshold 0.72 (forward and backward pass averaged) and HD-D with sample size 42.
- **Readability:** Flesch-Amstad (German) and Erste Wiener Sachtextformel, with a heuristic German syllable counter (diphthong-aware).
- **Aggregation:** speaker-level means, so each speaker weighs equally; 95% CIs from a speaker-cluster bootstrap (1000 resamples).
- **Distinctive words:** weighted log-odds with an informative Dirichlet prior (Monroe et al. 2008; Fightin' Words). Each party is compared with the other parties of the same WP; the prior is WP-pooled counts (α₀ = 10,000); words need a combined count of at least 50.

## First results (WP 20–21, Zenodo snapshot to 2026-01-15)

MTLD and Flesch-DE, rounded to one decimal as in `data/summary.csv`. Groups with fewer than 5 speakers are omitted (WP 21 `fraktionslos` has 1 speaker). WP 21 covers 51 sessions.

| WP | Party | Speeches | Speakers | MTLD [95% CI] | Flesch-DE |
|---|---|---|---|---|---|
| 20 | AfD | 2958 | 80 | 120.0 [116.2, 123.8] | 49.1 |
| 20 | BSW | 152 | 10 | 113.4 [104.1, 121.7] | 53.3 |
| 20 | BÜNDNIS 90/DIE GRÜNEN | 4417 | 123 | 103.1 [100.7, 105.3] | 48.8 |
| 20 | CDU/CSU | 5611 | 201 | 107.8 [105.8, 109.8] | 49.3 |
| 20 | DIE LINKE | 1852 | 42 | 119.2 [114.9, 123.7] | 49.7 |
| 20 | FDP | 3548 | 97 | 106.8 [104.3, 109.5] | 47.3 |
| 20 | SPD | 6661 | 226 | 104.3 [102.6, 106.1] | 48.3 |
| 20 | fraktionslos | 482 | 41 | 111.0 [103.6, 118.4] | 52.0 |
| 21 | AfD | 1264 | 149 | 123.7 [120.3, 127.2] | 49.3 |
| 21 | BÜNDNIS 90/DIE GRÜNEN | 877 | 85 | 104.6 [101.5, 107.5] | 50.9 |
| 21 | CDU/CSU | 1800 | 197 | 104.5 [102.1, 106.9] | 48.7 |
| 21 | DIE LINKE | 621 | 62 | 119.6 [114.2, 125.3] | 50.7 |
| 21 | SPD | 1302 | 113 | 103.2 [100.2, 106.1] | 49.2 |

Top 8 "over" words per party in WP 21, ranked by log-odds z-score (`data/distinctive_words.csv`, lowercased):

- **AfD:** bürger, sie, cdu, grünen, deutschland, steuerzahler, alternative, euro
- **BÜNDNIS 90/DIE GRÜNEN:** sie, menschen, grüne, klimakrise, jetzt, merz, klimaschutz, herr
- **CDU/CSU:** wir, auch, europäischen, deswegen, müssen, uns, geehrten, wettbewerbsfähigkeit
- **DIE LINKE:** sie, linke, menschen, endlich, doch, aufrüstung, rüstung, statt
- **SPD:** wir, kolleginnen, dass, ich, kollegen, investieren, liebe, auch

AfD and DIE LINKE show the highest lexical diversity in both Wahlperioden, and the gap to the other parties is larger than the length effect noted under Caveats. Readability differences are small: the five parties in WP 21 lie between 48.7 and 50.9 Flesch-DE. These are descriptive observations only; government/opposition status and agenda topics confound them (see [Caveats](#caveats)).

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
3. Official XML parser + DIP sync, validated against Zenodo.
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

- **Chair-text leakage:** about 1.4% of speeches contain chair procedure text (e.g. the vote announcement after the speaker's closing words). They are flagged `chair_suspect` and excluded. Only the official XML parser (Phase 1) can fix this at the source.
- **Party mapping is per speaker, not per date:** e.g. Wissing left the FDP on 2024-11-26.
- **MTLD is mildly length-dependent:** an inverted U, with medians of 95–110 across length bins. The party gap (AfD and DIE LINKE about 120 vs. SPD, Grüne and Union about 104) is larger than this effect.

## License / data

Zenodo CPP-BT corpus is CC0 (Sean Fobbe). Bundestag protocols are official works; DIP data is free, with attribution required for commercial use.

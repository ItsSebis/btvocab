# btvocab

A thin, lightweight Rust CLI that imports German Bundestag plenary speeches and compares parties (Fraktionen) on **vocabulary quantity and quality**: lexical diversity, rarity, readability, rhetorical markers, distinctive words, plus an applause/heckle interaction graph from the transcript comments.

> **Status:** early scaffold (Phase 0). All subcommands are stubs. See [PLAN.md](PLAN.md) for the full research notes and roadmap.

This is a descriptive-linguistics tool. A "vocabulary quality" score describes a *text*, not the intelligence of a person or the merit of a party's politics (see [Caveats](#caveats)).

## Usage

```
btvocab [--data-dir data] <COMMAND>

  fetch                 Sync plenary protocols (DIP API discovery → XML in <data-dir>/raw)
  parse                 Parse protocol XML → speeches + comments
  analyze               Compute per-speech metrics → metrics.csv
  report                Generate a static single-file HTML report
  import-zenodo <file>  Load the Zenodo CPP-BT Reden_Gesamt CSV/Parquet (Phase 0)
```

Build:

```sh
cargo build --release
./target/release/btvocab --help
```

## Data sources

| Source | Use | Notes |
|---|---|---|
| **Zenodo CPP-BT** ([10.5281/zenodo.18177196](https://zenodo.org/records/18177196)) | Phase 0 prototype, cross-check | All protocols WP 1–21 split into speeches; speaker/Fraktion/role from WP 18. CC0. Snapshot (Jan 2026). `Reden_Gesamt`: ~118 MB zipped CSV or ~188 MB Parquet. |
| **Bundestag Open Data XML** ([bundestag.de/services/opendata](https://www.bundestag.de/services/opendata)) | Phase 1 text source | Structured speaker markup from WP 19 ([DTD](https://www.bundestag.de/resource/blob/575720/dbtplenarprotokoll.dtd)). Download tables are JS-rendered. |
| **DIP API** (`https://search.dip.bundestag.de/api/v1`) | Discovery + incremental sync | Needs an API key in env var `DIP_API_KEY` (never hardcoded). Max 25 concurrent requests; cursor paging. Commercial use requires attribution to dip.bundestag.de. |

## Metrics (planned)

- **Quantity:** speeches, tokens, speech length, speaking share vs seat share, distinct speakers per party.
- **Lexical diversity:** MTLD and HD-D (length-robust; plain TTR is not), on stemmed/lemmatized tokens.
- **Rarity:** share of tokens in low-frequency bands (corpus-derived or external German frequency list).
- **Readability:** Flesch-Amstad, Wiener Sachtextformel, sentence/word length, long-word share.
- **Rhetorical markers:** per-1000-token rates from configurable TOML word lists.
- **Distinctive vocabulary:** weighted log-odds with informative Dirichlet prior (Monroe et al. 2008).
- **Interaction:** applause / heckles given and received, party × party matrix.
- Everything reported per speech and per speaker, with speaker-bootstrap confidence intervals, by Wahlperiode and by government/opposition role.

## Design

Single binary, no async runtime, no DB server. Planned crates: `clap`, `ureq` (rustls), `quick-xml`, `unicode-segmentation`, `rust-stemmers`, `rayon`, `rusqlite` (bundled), `serde`/`toml`, `rand`. Output: SQLite + CSV, and one self-contained HTML report.

## Roadmap

1. `import-zenodo` + `analyze` (MTLD, readability) on WP 20–21 → first party comparison table.
2. Log-odds distinctive words + speaker-bootstrap CIs.
3. Official XML parser + DIP sync, validated against Zenodo.
4. Comments / applause matrix.
5. HTML report + methodology & caveats.

## Caveats

- **Government vs opposition** roles confound party comparisons (ministers speak differently; roles change between WPs).
- **Transcripts are edited** and cleaned, so fillers/disfluencies can't be measured; this is written-up spoken language.
- **Prepared vs spontaneous:** short interventions and questions behave differently; filter or analyze separately.
- **Ghostwriting:** scores measure the text, not the MP. Don't rank individuals as "smarter".
- **Small groups** (BSW, fraktionslos) have large variance; CIs are shown and tiny groups hidden.
- **Length and topic bias:** controlled via length-robust metrics and grouping by agenda item.
- **Party label drift:** Fraktion names are normalized; members switching Fraktion are handled per speech.

## License / data

Zenodo CPP-BT corpus is CC0 (Sean Fobbe). Bundestag protocols are official works; DIP data is free, with attribution required for commercial use.

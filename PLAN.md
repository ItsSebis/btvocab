# Bundestag Speech Analyzer (Rust) — Research & Plan

Handoff for Claude Code. Goal: a **thin, light Rust CLI** that imports Bundestag plenary data, and compares parties on vocabulary quality/quantity (successor to Sebi's deprecated podcast vocabulary checker). Language of the data: German.

Status legend: **[verified]** = confirmed from a fetched source this session. **[verify]** = from memory or unconfirmed; check before relying on it.

---

## 1. Data sources (pick one per phase)

### A. Zenodo corpus CPP-BT — fastest start, use for the prototype
- Corpus of all plenary protocols, WP 1–21, already split into individual speeches with speaker name/ID, Fraktion, role (Amt) **from WP 18 onward**. [verified]
- Version 2026-01-17: 4,610 protocols, ~367M tokens, **CC0**. DOI 10.5281/zenodo.18177196, https://zenodo.org/records/18177196 [verified]
- Files: `Reden_Gesamt` = **117.8 MB zipped CSV** or **187.9 MB Parquet**; full protocols are 0.8–1.4 GB (don't need them). CSV has up to 35 columns; the exact list is in the Codebook PDF on the record page. [verified]
- Pro: no parsing work, stable schema, someone already did the hard speaker/party attribution. Con: snapshot, not live (Jan 2026); the newest sessions need source B/C.
- Use it to (1) prototype the analysis fast and (2) cross-check own parser output on the same sessions.

### B. Official Open Data XML from bundestag.de — own parser, always current
- Page: https://www.bundestag.de/services/opendata. Offers all Plenarprotokolle (and Drucksachen) since WP 1 as XML/JSON. [verified]
- **The per-Wahlperiode download tables are filled by JavaScript** (the page text shows only "Inhalte werden geladen"), so plain `curl` of the page will NOT reveal the file links. Options: use a browser (Claude in Chrome / headless) once to collect links, or use source C. [verified]
- DTD valid from WP 19 (stand 2023-09-05): https://www.bundestag.de/resource/blob/575720/dbtplenarprotokoll.dtd
- Annotated DTD docs (PDF): https://www.bundestag.de/resource/blob/577234/dbtplenarprotokoll_kommentiert.pdf [verified]
- The fetch tool could not read the DTD (binary), so **download the DTD yourself and read it** before writing the parser.
- Protocols are published usually on the next working day. [verified]
- Before WP 19 the official XML is essentially plain text wrapped in a tag with minimal metadata; the structured speaker markup is WP 19+. [verified for the "old format = plain text"; WP19 cutoff from the DTD note]
- Also on that page: **MdB-Stammdaten.zip** (member master data XML, party membership history; stand 2026-04-29, https://www.bundestag.de/resource/blob/472878/MdB-Stammdaten.zip) and **Abstimmungslisten** (roll-call votes as XLSX/PDF). [verified listing; contents not inspected]

### C. DIP API — structured, filterable, needs a key
- Base: `https://search.dip.bundestag.de/api/v1`, OpenAPI: `.../api/v1/openapi.yaml`, Swagger UI: `.../api/v1/swagger-ui/` [verified]
- Auth: 42-char API key, sent as header `Authorization: ApiKey <key>` or query param `apikey`. A public key is published on https://dip.bundestag.de/über-dip/hilfe/api; a personal permanent key can be requested by mail to parlamentsdokumentation@bundestag.de. [verified] The public key has been rotated/expired in the past, so **never hardcode it**; read from env var `DIP_API_KEY`.
- Paging: max 100 entities per request (**full-text resource types max 10**); repeat the request with the `cursor` from the last response; stop when the cursor stops changing. Results sorted by date+ID descending. Asks for **no more than 25 concurrent requests**. Formats: JSON or XML via `format`. Read-only (GET/HEAD/OPTIONS). [verified]
- Filters seen: `f.zuordnung=BT`, `f.datum.start`, `f.datum.end`, `f.aktualisiert.start` (incremental updates!). [verified]
- A `plenarprotokoll-text` endpoint (`GET /plenarprotokoll-text`, `/plenarprotokoll-text/{id}`) is listed by third-party client libs, but the official info sheet excerpt didn't document it. **Check the OpenAPI yaml.** [partly verified]
- Terms: commercial use requires a note that the data is free at dip.bundestag.de. [verified]
- Use for: incremental sync (`f.aktualisiert.start`) and resolving protocol IDs → XML/PDF URLs, instead of scraping the JS page.

### Recommendation
1. **Phase 0 (prototype):** Zenodo `Reden_Gesamt` Parquet/CSV (WP 18–21).
2. **Phase 1 (real tool):** DIP API for discovery + sync, official XML (WP 19+) for text, own parser. Validate parser against Zenodo on 2–3 sessions.
3. Skip pre-WP 18 unless wanted for long-term trends (needs fuzzy speaker attribution; use Zenodo's CSV there instead).

---

## 2. XML structure (WP 19+) — [verify against the DTD]
From memory of the `dbtplenarprotokoll` format; confirm every name against the DTD:
- Root `<dbtplenarprotokoll>` with attrs like `wahlperiode`, `sitzung-nr`, `sitzung-datum`.
- `<sitzungsverlauf>` → `<tagesordnungspunkt top-id="...">` → `<rede id="ID...">`.
- Inside `<rede>`: `<p klasse="redner">` containing `<redner id="..."><name><titel/><vorname/><nachname/><namenszusatz/><fraktion/><rolle>…</rolle></name></redner>`; speech paragraphs `<p klasse="J">` / `J_1` / `O`; interjections as `<kommentar>…</kommentar>` ("Beifall bei der AfD", "Zuruf von der SPD: …").
- `<rednerliste>` at the top lists all speakers with IDs → join key to MdB-Stammdaten.
- Note: the GermaParl derived TEI format (`<sp who name party parliamentary_group role>`, `<stage type="interjection">`) is a *different*, unofficial schema; don't mix them up. [verified]

Parser rules:
- Speech text = `<p>` paragraphs of a `<rede>` excluding the speaker-announcement `<p klasse="redner">` and excluding `<kommentar>`. Keep comments in a separate table (they are data, see §3).
- A `<rede>` can include interruptions by the Präsident/Präsidentin — **drop paragraphs not by the main speaker** (they appear as their own `<redner>` blocks inside the rede).
- Exclude speeches by chair roles (Präsident/Vizepräsident) from party comparison.
- Normalize Fraktion labels: CDU/CSU, SPD, BÜNDNIS 90/DIE GRÜNEN, FDP, AfD, DIE LINKE, BSW (Gruppe in WP 20 after the Linke split), fraktionslos. Spellings vary between sessions.

---

## 3. What to analyze (party vs party)

Unit of analysis matters: a few loud speakers can dominate a party. Always report **per-speech and per-speaker** aggregates, and bootstrap over speakers for confidence intervals.

**Quantity**
- Speeches, tokens, mean/median speech length, speaking time share vs seat share.
- Number of distinct speakers per party (breadth vs a few frontbenchers).
- Share of speeches by government vs opposition (role confound, see §5).

**Vocabulary quality** (port of the podcast checker)
- **Lexical diversity, length-robust:** MTLD (and HD-D). Plain TTR is length-biased; speeches range from 1 to 20 min.
- **Lemmatize/stem first.** Rust options: `rust-stemmers` (Snowball German; it's a stemmer, not a lemmatizer, so "Häuser/Haus" may still differ; acceptable for diversity, not for display). [verified crate; quality tradeoff known]. For real lemmas, consider a lemma-dictionary lookup built from a German lexicon (e.g. a Wiktionary/other lemma list) [verify]. Keep it behind a trait so it can be swapped.
- **Rarity score:** share of tokens in a rare frequency band. No verified Rust wordfreq port; derive the frequency table from the corpus itself (all parties pooled) or load a German frequency list (e.g. Leipzig Corpora) [verify]. Compute Zipf-like log frequency per lemma.
- **Readability:** Flesch-Amstad (German Flesch), Wiener Sachtextformel; sentence length, word length (long compounds are German-specific signal), share of words >3 syllables.
- **Fillers / rhetorical markers:** per-1000-token rates of e.g. "ich sage ganz klar", "liebe Kolleginnen und Kollegen", "Herr Präsident", "wir müssen"; configurable word lists in a TOML file.
- **Distinctive vocabulary per party:** weighted log-odds with informative Dirichlet prior (Monroe et al. 2008, "Fightin' Words") — beats raw frequency or tf-idf for small groups. Output top-N words per party and per Wahlperiode.
- **Anglicism / Fremdwort share** (optional, needs a list).

**Interaction (from `<kommentar>`)**
- Beifall (applause) received per speech, by *which* party applauds whom (matrix party×party).
- Zwischenrufe (heckles) given/received, Heiterkeit, Widerspruch.
- This is a cheap, interesting side dataset: an applause/heckle graph.

**Trends & structure**
- Per Wahlperiode and per year (WP 19 → 21): did vocabulary quality shift? Effect of new Bundestag composition.
- By topic: group by Tagesordnungspunkt title or Drucksache category (join via DIP) to control for topic.
- Speaker-level leaderboard (min. N speeches) — with the caveat in §5.

**Optional extensions (cheap, via other files from the same portal)**
- Party cohesion from Abstimmungslisten (roll-call XLSX).
- Speaker demographics from MdB-Stammdaten (age, gender, profession) as controls. Only use as aggregate controls; be careful about conclusions on individuals.

---

## 4. Rust design ("thin and light")

Single binary, few deps, no async runtime, no DB server.

```
btvocab fetch     # sync protocols (DIP discovery → XML files into ./data/raw)
btvocab parse     # XML → speeches.parquet/sqlite + comments table
btvocab analyze   # compute metrics → metrics.csv
btvocab report    # static single-file HTML report (inline SVG/JS, no server)
btvocab import-zenodo <file>   # Phase 0: load CPP-BT Reden CSV/Parquet
```

Suggested crates (confirm current versions):
- HTTP: `ureq` (blocking, small) with rustls; respect ≤25 concurrent (a small thread pool is plenty); on-disk cache keyed by protocol ID, `If-Modified-Since`/`f.aktualisiert.start` for incremental runs.
- XML: `quick-xml` (streaming; protocols are large, no need for a DOM).
- Text: `unicode-segmentation`, `rust-stemmers` (German), own sentence splitter (German abbreviations: "Dr.", "z. B.", "Nr.", "§").
- Parallelism: `rayon` over speeches.
- Storage: SQLite via `rusqlite` (bundled) for speeches + metrics (queryable, single file) **or** Parquet via `arrow`/`parquet` (heavier). Prefer SQLite + CSV export for lightness.
- CLI/config: `clap`, `serde`, `toml`.
- Stats: hand-roll MTLD, HD-D, log-odds, bootstrap (`rand`); no heavy stats crate needed.
- Reporting: generate one HTML file with embedded data + small vanilla JS charts (no build step). Optional later: `ratatui` TUI.

Data model (minimal):
- `speech(id, protocol_id, wahlperiode, session, date, tagesordnungspunkt, speaker_id, speaker_name, fraktion, role, text, n_tokens)`
- `comment(speech_id, kind, from_party[], text)`
- `metrics(speech_id, mtld, hdd, rarity, flesch_de, wstf, avg_sent_len, ...)`

Testing: golden-file tests with 2–3 real protocol XMLs (the Bundestag texts are public domain/amtliche Werke [verify licensing statement per file]); compare token counts/speech counts to the Zenodo corpus for the same sessions.

---

## 5. Pitfalls to document in the tool and report
- **Government vs opposition confound:** ministers/Staatssekretäre speak differently from backbenchers; the role changed between WPs (e.g., Union in opposition WP 20, government WP 21). Report by role (Amt) and by government/opposition, not just party.
- **Speeches are edited:** speakers may correct transcripts before publication, but without changing meaning. [verified] Transcripts are cleaned, so disfluency/filler analysis (as in podcasts) is NOT possible here; this is written-up spoken language.
- **Prepared vs spontaneous:** Kurzinterventionen/Zwischenfragen are short and unscripted; filter by length or analyze separately.
- **Ghostwriting/staff:** a "vocabulary quality" score measures the text, not the MP. Avoid ranking individual people as "smarter"; "quality" ≠ better politics. Frame the tool as descriptive linguistics.
- **Small groups:** BSW (Gruppe), fraktionslos, and parties with few speakers → huge variance. Show CIs; hide groups below a minimum.
- **Length bias** (TTR) and **topic bias** (budget debates vs. foreign policy) — control by TOP/topic.
- **Party label drift:** unify names; handle Fraktion changes mid-WP (people switching).

---

## 6. Suggested milestones
1. `import-zenodo` + `analyze` with MTLD/readability on WP 20–21 → first party comparison table (1 evening).
2. Add log-odds distinctive words + CIs by speaker bootstrap.
3. Official XML parser + DIP sync; verify against Zenodo.
4. Comments/applause matrix.
5. HTML report + README with methodology & caveats (§5).

## Sources
- https://www.bundestag.de/services/opendata
- https://dip.bundestag.de/documents/informationsblatt_zur_dip_api.pdf
- https://search.dip.bundestag.de/api/v1/openapi.yaml
- https://dip.bundestag.de/documents/nutzungsbedingungen_dip.pdf
- https://zenodo.org/records/18177196 (CPP-BT, Sean Fobbe, CC0)
- https://nolram567.github.io/GermaParlPy/xml-structure.html (derived TEI schema)
- https://docs.rs/rust-stemmers/1.2.0
- Weissweiler & Fraser (2017), German stemmer comparison: https://www.cis.lmu.de/~weissweiler/cistem

# Zenodo CPP-BT `Reden_Gesamt` — inspection notes

Inspected 2026-11-29. Record: https://zenodo.org/records/18177196 (version 2026-01-17, CC0, Sean Fobbe).

## Getting the file

File list via the Zenodo API (`https://zenodo.org/api/records/18177196`); download URL pattern:
`https://zenodo.org/api/records/18177196/files/<key>/content`.

| key | size | md5 |
|---|---|---|
| `CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.zip` | 117,814,684 | `9b03325c65c6930bc5e44d4206ce3d42` |
| `CPP-BT_2026-01-17_Codebook.pdf` | 832,949 | `fabc7df2fc7029d142237ab81227732e` |

The zip holds one file, `CPP-BT_2026-01-17_DE_CSV_Reden_Gesamt.csv` (382 MB uncompressed). Other files in the record: Parquet (188 MB), `Reden_Metadaten` CSV (10 MB, presumably no text), full protocols (0.8–1.4 GB).

## Format

- RFC-4180 CSV: comma separator, every string field double-quoted, header row, UTF-8, no BOM.
- Missing values are the literal string `NA` (R export). Some fields are `""` instead (e.g. `rede_zitate`, 289× `redner_rolle_kurz`) → treat both `NA` and `""` as null.
- Max field length 67k chars; the CSV reader needs no special limits in Rust (`csv` crate is fine).
- Multi-valued fields `rede_zitate` and `rede_kommentare` are joined with `|`.

## Columns (35)

`doc_id, wahlperiode, sitzung_nr, sitzung_datum, sitzung_jahr, sitzung_start, sitzung_ende, sitzung_naechste, dokumentart, berichtart, protokoll_nr, protokoll_seite, sitzungstitel, sitzungstitel_zusatz, rede_id, rede_text, rede_zitate, rede_kommentare, redner_id, redner_titel, redner_vorname, redner_nachname, redner_namenszusatz, redner_ortszusatz, redner_fraktion, redner_rolle_kurz, redner_rolle_lang, zeichen, tokens, typen, saetze, version, doi_concept, doi_version, lizenz`

Constant (ignore): `dokumentart`, `berichtart`, `version`, `doi_*`, `lizenz`; `sitzungstitel_zusatz` is always NA.
Note: `doi_version` says `10.5281/zenodo.15462956` (the previous version's DOI) even though this is the 2026-01-17 record — cosmetic upstream issue.

Mapping from official XML (codebook §5.4.2.3): `/rede/@id → rede_id`, `/rede/p → rede_text`, `/rede/zitat → rede_zitate`, `/rede/kommentar → rede_kommentare`, `/redner/* → redner_*`. So `rede_id` is the same as the official XML `<rede id>` → join key for validating our own parser later.

## Contents

78,188 speeches, **WP 18–21 only** (this file has no earlier WPs). `rede_id` is unique.

| WP | dates | sessions | speeches | speakers | tokens | median tokens |
|---|---|---|---|---|---|---|
| 18 | 2013-10-22 – 2017-09-05 | 244 | 18,524 | 683 | 15.7 M | 813 |
| 19 | 2017-10-24 – 2021-09-07 | 239 | 26,960 | 791 | 16.9 M | 628 |
| 20 | 2021-10-26 – 2025-03-18 | 214 | 26,537 | 803 | 14.9 M | 562 |
| 21 | 2025-03-25 – 2026-01-15 | 51 | 6,167 | 615 | 3.2 M | 521 |

`tokens`/`typen` are whitespace-split counts, no lowercasing or stemming → don't reuse them for metrics; recompute.

### Fraktion labels

Already clean and consistent: `CDU/CSU`, `SPD`, `BÜNDNIS 90/DIE GRÜNEN`, `DIE LINKE`, `AfD`, `FDP`, `fraktionslos`, `BSW` (153, WP 20 only). No spelling drift was found within this file.

**`redner_fraktion = NA` for 9,271 speeches (12%)**: these are government members (Bundeskanzler/in, Bundesminister/in, Parl. Staatssekretär/in, Staatsminister/in, Beauftragte), identified by `redner_rolle_kurz`/`redner_rolle_lang`. The official XML gives no Fraktion when someone speaks as a government member. 360 of them also have no `rolle_kurz` but do have `rolle_lang` (e.g. Merkel 218× "Bundeskanzlerin"). Six rows have no speaker at all (`redner_id` NA).
→ Implemented: curated `config/speaker_parties.csv` (70 non-MP speakers, reviewed; pseudo-IDs `99999…`, some people have 2–3 IDs), then the Fraktion of the same `redner_id` in the same WP/any WP. Leaves 15 speeches unassigned. Known limit: mapping is per speaker not per date (Wissing left FDP 2024-11-26).
  → Originally: we need a speaker→party mapping for government speakers: take the Fraktion from the same `redner_id`'s other speeches in the same WP (simple, covers most MPs), or later MdB-Stammdaten. Keep `role` as its own column so government speeches can be analyzed separately (PLAN §5 confound).

### Data quality issues

- **Chair text leaks into `rede_text`** despite the codebook saying presidential remarks are removed ("except with faulty XML annotation"). Phrase search found ≥ 590 speeches (~0.8%, lower bound) containing lines like "Das Wort hat jetzt der Kollege …", "Ich schließe die Aussprache. Wir kommen zur Abstimmung …", "Gestatten Sie eine Zwischenfrage …?", and even full roll-call name lists (e.g. `ID1800301200`). First row `ID1800100100` (Kauder) also contains the Alterspräsident's procedural text. More common in WP 18/19 than WP 21.
  Import flags these as `chair_suspect` (phrase list in `src/zenodo.rs`): **1.4% of speeches** once "Wir kommen zur Abstimmung …"/"damit schließe ich die Aussprache" are included — typically the chair's voting procedure appended after the speaker's "Herzlichen Dank."
  → Accept for the prototype (exclude flagged speeches in analysis), maybe trim trailing "Das Wort hat …"/"Ich schließe die Aussprache…" with a heuristic. The real fix is our own XML parser (Phase 1); compare by `rede_id`.
- 64 speeches have empty `rede_text`; min tokens 0. 1,339 speeches < 50 tokens (short interventions / failed annotation) → filter via a min-token threshold.
- `rede_kommentare` items look like `(Beifall bei der SPD sowie bei Abgeordneten des BÜNDNISSES 90/DIE GRÜNEN und der FDP)` and `(Dr. X [AfD]: …)` — party names appear in declined forms (`BÜNDNISSES`), so the comment parser needs its own normalization. ~381k Beifall, ~28k Zuruf(e), 8k Heiterkeit, 5.7k Lachen, 2k Widerspruch, plus many named interjections starting with a person's name.

## Proposed SQLite schema for `import-zenodo`

```sql
CREATE TABLE speech (
  id            TEXT PRIMARY KEY,   -- rede_id, e.g. ID2010010000
  source        TEXT NOT NULL,      -- 'zenodo-2026-01-17' | 'bt-xml'
  wahlperiode   INTEGER NOT NULL,
  session       INTEGER NOT NULL,   -- sitzung_nr
  date          TEXT NOT NULL,      -- ISO yyyy-mm-dd
  speaker_id    TEXT,               -- redner_id (Bundestag ID, joins MdB-Stammdaten)
  speaker_name  TEXT,               -- "Titel Vorname Namenszusatz Nachname"
  fraktion      TEXT,               -- as in source (NULL for government role)
  party         TEXT,               -- normalized analysis group (fraktion or inferred)
  role          TEXT,               -- rolle_lang, NULL for plain MPs
  is_government INTEGER NOT NULL,   -- role present
  text          TEXT NOT NULL,
  n_tokens_src  INTEGER             -- source token count, for sanity checks only
);
CREATE TABLE comment (speech_id TEXT NOT NULL REFERENCES speech(id), seq INTEGER NOT NULL, text TEXT NOT NULL, PRIMARY KEY (speech_id, seq));
CREATE TABLE quote   (speech_id TEXT NOT NULL REFERENCES speech(id), seq INTEGER NOT NULL, text TEXT NOT NULL, PRIMARY KEY (speech_id, seq));
```

Crates: `zip` (stream the CSV entry, no extraction), `csv`, `rusqlite` (`bundled`). `tagesordnungspunkt` is not in this file → stays NULL / comes later from XML.

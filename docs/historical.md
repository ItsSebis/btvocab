# Historical coverage plan (WP 1–17, 1949–2013)

Goal: compare vocabulary across eras (Bonn republic, reunification, Berlin republic) with the
same metrics as WP 18–21. Inspected 2026-11-29.

## What exists

| WP | Years | Source | Format | Speaker markup |
|---|---|---|---|---|
| 18–21 | 2013– | `dserver.bundestag.de/btp/WW/WWNNN.xml` (`btvocab fetch`) | `dbtplenarprotokoll` DTD | yes: `<rede>`, `<redner id>`, Fraktion, role, `<kommentar>`, chair `<name>` |
| 1–17 | 1949–2013 | `ppNN.zip` from bundestag.de Open Data (`btvocab fetch --archive --wahlperiode 1-17`, 582 MB for 1–18) | `<DOKUMENT><WAHLPERIODE/><NR/><DATUM/><TEXT>…</TEXT>` | **none**: one plain-text block per session |

Notes:
- Structured XML exists for WP 18 on dserver even though the Open Data page only lists WP 19+.
  `dserver …/btp/17/17050.xml` → 404, so WP ≤ 17 is text-only.
- Early WPs are OCR'd (e.g. "Funkte" for "Punkte", line-break hyphenation, page headers like
  "Deutscher Bundestag — 2. Sitzung. Bonn, Montag, den 12. September 1949 9").
- Orthography changes (1996/2006 reform: "daß" → "dass") affect type counts and word lists →
  normalize ß/ss for cross-era diversity metrics (stemmer handles most; add an explicit
  `daß→dass` style normalization for era comparisons).

## Text conventions in the old format (same from 1949 to 2013)

- Speaker turn = line starting a paragraph with
  - `Name (PARTEI): text` / `Dr. Name (Ort) (PARTEI): text` — MPs, e.g. `Dr. Adenauer (CDU):`, `Reimann (KPD):`, `Schäfer (Offenburg) (SPD):`, `Frau Reetz (GRÜNE):`, `Dr. Gregor Gysi (DIE LINKE):`
  - `Präsident Dr. Köhler:` / `Vizepräsident …:` / `Alterspräsident Löbe:` — chair
  - `Name, Bundesminister für …:` / `Arnold, Präsident des Bundesrats:` — government / Bundesrat
- Interjections: lines in parentheses, e.g. `(Sehr wahr! rechts.)`, `(Abg. Dr. Adenauer: Herr Präsident, …)`, `(Beifall bei der SPD)`; may wrap over lines.
- Table of contents + attendance/vote lists at start/end (must be cut).

## Plan

1. **`oldtext.rs` segmenter** (pure): split `<TEXT>` into turns with a line-start regex family
   (above), joining wrapped lines and de-hyphenating line breaks; classify turn kind
   (mp / chair / government / bundesrat / other); collect parenthesised interjections as comments.
   Cut ToC (until first "Die Sitzung wird um … eröffnet") and annexes ("Anlage 1" …).
2. **Speech assembly**: consecutive turns by the same speaker, interrupted only by chair/
   interjections, form one speech; Zwischenfragen by others become separate short speeches
   (same rule as the XML parser: main-speaker text only).
3. **Speaker/party resolution**: party from the bracket (normalize historic labels: CDU/CSU,
   SPD, FDP, DP, BHE/GB-BHE, KPD, BP, Zentrum, WAV, DRP, GRÜNE, PDS, PDS/Linke Liste, …);
   person IDs via MdB-Stammdaten (`MdB-Stammdaten.zip`, names + WP + party history) for
   speaker-level bootstrap. Government speakers via name → Stammdaten party.
4. **Validation**: run the segmenter on WP 18 archive text and compare with WP 18 structured XML
   by session (speech counts, per-speaker token totals) — this gives a measured error rate for
   the old-format pipeline before trusting WP 1–17.
5. **Era analysis**: `analyze --wahlperiode 1-21`, per-WP trend charts in the report; group
   party families across eras (e.g. Union, SPD, FDP, Grüne/Bündnis 90, PDS/Linke).

Alternative/cross-check: the *Open Discourse* corpus (Richter et al., Harvard Dataverse, CC0?
— verify licence) has all speeches 1949–2021 segmented and attributed; usable like Zenodo as an
import source and as validation for our own segmenter.

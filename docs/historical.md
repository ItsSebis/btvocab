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

## Survey results (2026-11-29; 30 random sessions per WP, prototype segmenter)

**Layout differs by era more than turn syntax does:**

| WP | Layout | Page noise to strip |
|---|---|---|
| 1–2 | one paragraph per line | page-break captions `(Dr. Schmid [Tübingen])`, even mid-word (~70/session) |
| 3–12 | one paragraph per line | running headers `Deutscher Bundestag — 5. Wahlperiode — 80. Sitzung. Bonn, …<TAB>4321` (50–90/session) |
| 13 | one paragraph per line | bare name-only caption lines mid-speech (~35/session) |
| 14–18 | hard-wrapped columns, end-of-line hyphens (~200/1000 lines), blank lines at page breaks | headers + `(A) (C)`/`(B) (D)` column markers (120–370/session) |

**Speaker turns** (all eras): `Name (PARTEI):`, `Dr. Name (Ort) (PARTEI):`, `Name (PARTEI) :` (space before
colon, WP 3–9), chair `Präsident|Vizepräsident(in)|Alterspräsident [Dr.] Name:` (largest class),
government `Name, Bundesminister für …:` / role-only head line after a name line, Bundesrat
`Name (Land):` (WP 7–13), `Name (Fortsetzung):`, WP 1 Fragestunde `Dr. Arndt (SPD), Anfragender:`.
Heads can wrap over 2–3 lines with hyphenation (`BÜNDNIS 90/DIE GRÜ-` / `NEN):`); from WP 17 the chair
head may stand alone with text on the next line. Colon lines that are **not** turns: `Ich rufe … auf:`,
`Zu Frage B 149:`, `Frage des Abg. X:`, `Tagesordnungspunkt 14:`, `Beginn: 9.00 Uhr`, `Der Bundestag wolle beschließen:`, interjection continuation lines.

**Party labels**: WP 1: SPD, CDU, CSU (separate), FDP, KPD, DP, Z, BP, WAV, FU, BHE, DRP, guests
(`FU-Gast`, `CDU-Gast`, `FDP-Hosp.`); WP 2: GB/BHE, FVP; WP 3–9: SPD, CDU/CSU, FDP (+DP in WP 3);
WP 10–11: + GRÜNE, `Gruppe der PDS`; WP 12: `F.D.P.`/`FDP`, `PDS/Linke Liste`, `Bündnis 90/GRÜNE`;
WP 13–15: `F.D.P.`, PDS, BÜNDNIS 90/DIE GRÜNEN; WP 16–18: DIE LINKE. OCR damage < 0.5% of heads
(`CDTJ/CSU`, `CDUCSU`, `F.D:P.`, `FPD`, `GRÜNNEN`, `fraktionlos`) → normalize via whitespace-stripped,
uppercased lookup table. A Land name in the last bracket = Bundesrat, not a party.

**Structure**: debate starts after `Die Sitzung wird um … eröffnet.` (WP 1–2) or `Beginn: 9.00 Uhr`
(WP 3–18, 99–100%); ToC (`Inhalt:` / `I n h a l t :`) is 2–9% of the file before that. Ends at
`(Schluß der Sitzung: …)` / `(Schluß: …)` / `(Schluss: …)` (missing in 0–2 files per WP). After the end:
annexes (median 0–24% of the file; up to 53% in WP 8): corrections, absence lists, written answers,
vote lists, printer lines, and **speeches "zu Protokoll"** with normal heads (0/session WP 1–9 →
10–13/session WP 14–18). Some files hold **two sessions** (WP 1: 12 files, WP 4: 6, WP 3: 2), each with
own ToC/Beginn/Schluss.

**Interjections**: lines starting with `(` (250–1,100/session), 25–51% multi-line, inline negligible.
WP 1–7 `(Abg. Dr. Wuermeling: …)` / `(Zuruf rechts: …)` without party; WP 8+ `(Wehner [SPD]: …)`.
Detect by paren-depth tracking from a line-initial `(`; never treat their continuation lines as turns.

**Text quality**: good. Turn heads damaged < 1%. Umlaut OCR loss at word start (`Offentlich` 5–14% of
"Öffentl…" in WP 3–9, `Uber` ~2%). Orthography: `daß` WP 1–13, mixed WP 14, `dass` WP 15+.

**Validation (WP 18 text vs WP 18 XML, 14 sessions, 1,905 speeches)**: recall **0.974**, precision
**0.980** (misses: very long wrapped ministerial titles; one name spelling); word-count ratio
median 1.006 (q90 1.09, sum 1.043 — headers/markers/hyphen splits; ~1.00 after filtering). Without the
Schluss cut, annex speeches drop precision to 0.57 in one session. WP 18 text represents WP 14–17 layout
only; for WP ≤ 17 the **ToC cross-check** gives a recall proxy: share of ToC speaker+party pairs found as
turns = 0.94–0.999 across all WPs (WP 2 lowest at 0.942).

## Plan

### Architecture
New module `src/oldtext.rs` (pure, unit-tested) producing the same `Protocol`/`Speech`/`Segment`
structures as `xmlparse.rs`, so `parse.rs`, metrics, analysis, export and website need no changes.
Source tag `bt-text`; speech id `txt:<WP><session:03>-<seq:04>` (no official rede ids before WP 18).
`fetch --archive` already downloads `ppNN.zip`; `parse` gains a second input: zip entries → `oldtext`.
Era-specific behaviour is a small `Era` config chosen by WP (layout: unwrapped/hard-wrapped; caption
style; interjection style), not separate parsers.

### Pipeline per file
1. **Normalize**: CRLF→LF, NBSP/soft hyphen, tabs.
2. **Split sessions**: detect multi-session files (`97. und 98. Sitzung` header, repeated
   `Beginn:`/Schluss); process each session separately, session numbers from the header.
3. **Cut**: keep text between debate start (`Beginn:` / `Die Sitzung wird … eröffnet.`) and the
   Schluss marker. Keep the annex separately and extract "zu Protokoll" speeches from it, flagged
   `in_anlage` (as the XML parser does) — excluded from default metrics (they were never spoken).
4. **Strip page noise** (era-dependent): running headers (regex on `Deutscher Bundestag [—–-] N.
   Wahlperiode [—–-] N. Sitzung`), page numbers, `(A)`–`(D)` column markers, page-break captions
   (WP 1–5 `(Name)` lines whose content is the current speaker/chair; WP 13 bare-name lines),
   printer lines.
5. **Join lines**: in hard-wrapped eras join lines into paragraphs; de-hyphenate across line and page
   breaks (`Ab-`+`geordneten` → `Abgeordneten`, but keep real hyphens before capitalized compounds
   `CDU/CSU-Fraktion`, `Bundes-` + lowercase continuation is a split, `Nord-` + `Ostsee` keeps hyphen).
6. **Interjections**: paren-depth state machine from line-initial `(`; collect as comments.
7. **Turn detection**: ordered regex family on paragraph starts (joined heads), with negative list
   (Fragestunde/agenda colon lines). Classify head: mp(party) / chair / government(role) /
   bundesrat(Land) / other. Party via normalization table; unknown labels → logged, NULL.
8. **Speech assembly** (same semantics as XML): a speech = a non-chair turn; chair turns become Chair
   segments inside the current speech; another MP's turn starts a new speech (Zwischenfrage), the
   main speaker's return continues their speech when it follows immediately after a chair-only or
   question interruption (`Name (Fortsetzung)` also continues).
9. **TOP / agenda**: from chair formulas `Ich rufe Punkt N der Tagesordnung auf:` + following title
   paragraph → `top_id`/`top_title` (enables topic control for all eras).

### Speaker identity (for speaker-level bootstrap)
Heads give only `[Dr.] Lastname [(Ort)] (PARTEI)` in early WPs. Resolve to MdB ids with
**MdB-Stammdaten** (`MdB-Stammdaten.zip`, WP + name + Ortszusatz + party history): unique match on
(WP, last name, party[, Ort]); otherwise key `WP:name:party`. Government members without Stammdaten
entry → name-based key; party from Stammdaten or the curated `config/speaker_parties.csv` (extend).

### Party families for era comparisons
Keep the original label per speech; add a `party_family` mapping for trends: Union (CDU, CSU,
CDU/CSU), SPD, FDP (FDP, F.D.P.; the FVP split from the FDP in 1956 and stays separate), Grüne (GRÜNE, Bündnis 90/GRÜNE, BÜNDNIS 90/DIE GRÜNEN),
PDS/Linke (Gruppe der PDS, PDS/Linke Liste, PDS, DIE LINKE), AfD, BSW, Kleinparteien 1949–61
(KPD, DP, Z, BP, WAV, FU, BHE/GB/BHE, DRP — shown individually where n is large enough), fraktionslos.

### Cross-era comparability of metrics
- **Orthography**: normalize `ß`→`ss` after short vowels per 1996 reform is hard; pragmatic: map the
  most frequent reform pairs (`daß→dass`, `muß→muss`, `läßt→lässt`, …; list derived from WP 14 where
  both occur) before stemming. Report MTLD with and without normalization once to show the effect.
- **OCR umlaut loss** (`Offentlich`): fix word-initial `O/U/A`+consonant cases via a lexicon check
  (word not in corpus vocabulary but umlaut variant frequent → replace). Measure the share fixed.
- Transcription conventions changed (editing style of the Stenografischer Dienst), so era
  differences partly reflect the record, not speech — state this on the website.

### Validation and acceptance criteria
1. WP 18 text vs XML (all 245 sessions, not 14): target recall ≥ 0.97, precision ≥ 0.97, word-count
   ratio median 0.99–1.01; per-party MTLD difference text vs XML within the CI. Automated as an
   ignored test / `btvocab validate-text --wahlperiode 18`.
2. WP ≤ 17: ToC cross-check per session (speaker+party in ToC found as turn) ≥ 0.95 median per WP;
   speeches-per-session and words-per-session distributions without outliers (flag sessions
   > 3 σ for manual look).
3. Hand-check 2 random sessions per era (WP 1, 5, 10, 13, 16): every turn boundary correct.
4. Optional external check against *Open Discourse* (all speeches 1949–2021; verify licence) by
   session: speech counts and per-speaker word totals.

### Milestones
1. `oldtext.rs` for WP 14–18 layout (hard-wrapped) + WP 18 validation harness (closest to ground
   truth). 2. Unwrapped eras WP 3–13 (headers, captions, `(P) :`). 3. WP 1–2 (captions, multi-session
   files, small parties). 4. Stammdaten speaker resolution. 5. Orthography/OCR normalization +
   cross-era website views (trend charts already support any number of WPs).

Estimated effort: milestone 1 ≈ one session of work; all five ≈ 3–4 sessions. Compute: parsing all
18 archives takes well under a minute; metrics for ~1M speeches a few minutes on this machine.

## Status: milestone 1 done (hard-wrapped layout WP 14–18)

Code: `src/oldtext.rs` (segmenter, pure), `src/textarchive.rs` (`parse --archive`, `validate-text`).

- `btvocab parse --archive --wahlperiode 14-17` stores speeches with source `bt-text`, id
  `txt:T<WP><session:03><seq:04>`, `speaker_id` NULL, comments as for XML; annex speeches
  ("zu Protokoll", § 31 GO explanations with heads) are stored too (as `parse` does for XML).
  Incremental via table `archive` (WP, zip fingerprint); `--force` re-parses. WP ≥ 18 is skipped
  unless `--include-overlap`. WP 14–17: 927 parts / 96,729 speeches in ~18 s (mostly SQLite).
- `btvocab validate-text --wahlperiode 18 [--sessions N,M] [--verbose] [--dump] [--show ID]`.
  Result (244 sessions; 18/020.xml holds session 21 and is skipped):
  speeches recall 0.995, precision 0.969 (0.976 without 5 sessions whose XML lacks speeches:
  25, 26, 30, 35, 83); turn level (convention-neutral) 0.993 / 0.988; word ratio median 1.000,
  q10 1.000, q90 1.006; party agreement 1.000 where the head has a party (government heads
  carry none; XML gives some ministers a Fraktion). Annex speeches recall 0.997, precision 0.977.
- Ground-truth caveats found: early WP 18 XML keeps Fragestunden/Befragungen outside `<rede>`
  (those text speeches are excluded from the comparison); some sessions split Zwischenfragen
  into separate `<rede>`s (158), place § 31 explanations in the plenary part, or misorder
  speeches; `xmlparse` drops the text following an inline head in the same `<p>` (annex speeches
  "Name (P): erster Absatz …"), so XML annex speeches lack their first paragraph (ratio 1.11).
- Text quirks handled: page captions before/after running headers, doubled headers,
  `eröffnet .` spacing (2015+), a fully doubled text layer (17/250), a repeated Gedenkstunde
  (14/17), Befragung/Fragestunde turns as separate speeches.

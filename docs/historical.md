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

## Status (2026-11-29): milestones 1–4 done; 5 (normalization part) implemented, not wired into metrics

Code: `src/oldtext.rs` (segmenter, pure), `src/textarchive.rs` (`parse --archive`, `validate-text`),
`src/stammdaten.rs` (speaker ids), `src/text.rs` (`normalized_words`).

Quick start (own data dir): `btvocab fetch --archive --wahlperiode 1-18`, `btvocab fetch --stammdaten`,
`btvocab parse --archive --wahlperiode 1-17`, `btvocab validate-text --wahlperiode N` (N = 18: vs XML;
N < 18: ToC cross-check).

### Milestone 1: hard-wrapped layout WP 14–18 (text as written at the time; numbers updated below)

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

### Milestone 1 follow-up: interjections inside heads

`Gerhard Schröder, Bundeskanzler (von der SPD mit Beifall begrüßt):` — parenthesised groups with
interjection cues (Beifall, begrüßt, Zuruf, Heiterkeit, …) are stripped from heads and stored as
comments of the turn. Roles are clean now (0 leaked); MP heads with such a group are recognised
(WP 14–17: +156 speeches). WP 18 validation unchanged.

### Milestone 2: unwrapped layout WP 3–13

`Layout::Unwrapped` (WP ≤ 13, `oldtext::layout_for`): one paragraph per line (a line ending in `-`
continues across page breaks), page captions next to running headers incl. `Müller (Berlin)` and
`Vizepräsident Frau Dr. Probst`, WP 13 bare-name captions after blank lines. Heads: `Frau` prefix,
lowercase particle start (`van Delden (CDU/CSU) :`), `Abg. X (Ort):` (elections), `Schriftführer`,
`Name (Ort), Bundesminister …` (group = Ortszusatz when it is no party), `X-Gast`/`Gast X`/`X-Hosp.`
→ Fraktion X, OCR-tolerant party labels (one/two edits; only CDU/CSU, SPD, FDP, Grüne, Linke, PDS).
Beginn variants: `(Beginn: 21.13 Uhr.)`, `Begin:`, `Beginn: 9.01` (no Uhr), Beginn glued to the
previous/next line. Duplicate sessions across files (e.g. 03097.xml and 03098.xml both hold
"97. und 98. Sitzung") are stored once. `parse --archive` re-parses when `SEGMENTER_VERSION`
(now 3) or the Stammdaten change (both are part of the stored fingerprint).

**Validation without XML** — `validate-text --wahlperiode N` (N < 18) runs a ToC cross-check per
file: recall = share of (surname, party) pairs listed in the table of contents that occur as turn
heads (main speakers or Zwischenfragen); precision proxy = share of parsed main speakers (with
party) listed in the ToC (a lower bound: the ToC omits Kurzinterventionen and Geschäftsordnung
turns, and has its own OCR/party-label variants). `--dump`, `--show ID`, `--verbose` (missed /
extra speakers per file) work as for WP 18.

| WP | files | speeches | ToC recall | file q10 | precision proxy |
|---|---|---|---|---|---|
| 1 | 282 | 13,256 | 0.973 | 0.923 | 0.898 |
| 2 | 227 | 10,414 | 0.986 | 0.948 | 0.893 |
| 3 | 168 | 9,241 | 0.989 | 0.968 | 0.950 |
| 4 | 198 | 20,866 | 0.985 | 0.958 | 0.955 |
| 5 | 247 | 31,090 | 0.987 | 0.958 | 0.939 |
| 6 | 199 | 21,568 | 0.990 | 0.959 | 0.931 |
| 7 | 259 | 29,103 | 0.992 | 0.969 | 0.933 |
| 8 | 230 | 25,603 | 0.987 | 0.964 | 0.941 |
| 9 | 142 | 14,252 | 0.993 | 0.969 | 0.939 |
| 10 | 256 | 29,242 | 0.991 | 0.969 | 0.956 |
| 11 | 236 | 23,113 | 0.994 | 0.985 | 0.950 |
| 12 | 243 | 22,977 | 0.988 | 0.961 | 0.906 |
| 13 | 248 | 22,195 | 0.993 | 0.969 | 0.903 |
| 14 | 253 | 23,386 | 0.987 | 0.966 | 0.878 |

(speeches = stored speeches incl. annex; the median file recall is 1.000 in every WP.) The WP 15–17
ToCs use a wrapped layout that the ToC parser does not read (those WPs are covered by the WP 18 XML
validation). Remaining ToC misses are mostly OCR in names (`Broil`/`Broll`, `Sohns`/`Solms`),
written statements in the annex without a head ("Schriftliche Erklärung des Abgeordneten …",
not stored) and ToC party errors. WP 18 vs XML after all changes: speeches recall 0.9954,
precision 0.9694; turns 0.9929 / 0.9883 (unchanged from milestone 1).

### Milestone 3: WP 1–2

Debate start `Die Sitzung wird um … eröffnet.` (also wrapped over two lines, `I Die …`,
`Die -Sitzung`; not `… wieder eröffnet` after a break); 1/1 (no formula) starts at the first chair
head. Page captions in parentheses (`(Arndgen)`, `(Präsident Dr. Köhler)`, `(Meyer [Westfalen])`)
are dropped instead of becoming interjections. Bullets/boxes (OCR noise, `(Zuruf …) •`) removed.
Party labels are kept as historical Fraktion/Gruppe labels: KPD, DP, Z, BP, WAV, FU, DRP, NR
(Nationale Rechte), SRP, SSW, BHE-DG (WP 1 group), GB/BHE (+ OCR variants), DP/DPB, FVP, DA
(Demokratische Arbeitsgemeinschaft); CDU and CSU stay separate in `fraktion` (WP 1–2 heads) and are
unified to CDU/CSU in `party` as before. `Berichterstatter` heads keep their party (role
`Berichterstatter`, role_kind `other`, i.e. excluded from the default party comparison).
Speeches WP 1: Union 3,842, SPD 3,064, FDP 1,856, KPD 1,345, DP 891, FU 397, Z 393, BP 380,
fraktionslos 204, WAV 179, DRP 141, BHE-DG 35, NR 24, SRP 23; WP 2: Union 3,789, SPD 3,327,
FDP 1,263, DP 610, GB/BHE 562, FVP 131, DA 24. 12 (WP 1) / 4 (WP 2) sessions appear in two files
and are stored once. A handful of OCR'd labels stay unknown (`DBP`, `DF`, `EU`, `NS`, `SP`: 1 each).

### Milestone 4: speaker ids from the MdB-Stammdaten

`btvocab fetch --stammdaten` downloads `MdB-Stammdaten.zip` (URL read from
https://www.bundestag.de/services/opendata, currently `/resource/blob/472878/MdB-Stammdaten.zip`;
file version 29.04.2026, 4,614 MdBs) to `<data-dir>/stammdaten/`. `src/stammdaten.rs` resolves
(surname, WP, party, Ortszusatz, first name) → MdB id: candidates = MdBs of the WP with that
surname (any historical name); narrowed by party family, Ort and first name (each only if
candidates remain); unique → id, otherwise NULL. A one-edit OCR variant of the surname is tried
only when the exact name has no candidate, the name has ≥ 5 letters and the party agrees. Not
resolved: Bundesrat members, civil-servant Staatssekretäre (`Staatssekretär im …`) and other
non-MP roles. The ids are the 8-digit Stammdaten ids (`11000001` …), the same id space as the XML
`redner id`. Table `mdb_fraktion (id, wahlperiode, seq, fraktion)` holds the Fraktionen per WP;
`infer_parties` uses it for speakers without a party in the head (after same-id speeches of the
WP, before same-id speeches of other WPs).

| WP | speeches | MP heads | MP heads with id | gov heads | gov with id | all with id | unassigned party¹ | Bundesrat |
|---|---|---|---|---|---|---|---|---|
| 1 | 13,256 | 11,397 | 0.989 | 1,532 | 0.716 | 0.935 | 440 | 16 |
| 2 | 10,414 | 8,158 | 0.991 | 2,164 | 0.635 | 0.909 | 691 | 12 |
| 3 | 9,241 | 6,155 | 0.995 | 3,051 | 0.472 | 0.819 | 1,135 | 2 |
| 4 | 20,866 | 10,780 | 0.997 | 10,053 | 0.558 | 0.784 | 3,212 | 4 |
| 5 | 31,090 | 15,973 | 0.993 | 15,036 | 0.523 | 0.764 | 3,973 | 15 |
| 6 | 21,568 | 10,912 | 0.996 | 10,611 | 0.856 | 0.925 | 610 | 10 |
| 7 | 29,103 | 14,801 | 0.993 | 13,271 | 0.893 | 0.912 | 833 | 117 |
| 8 | 25,603 | 12,937 | 0.988 | 9,497 | 0.892 | 0.830 | 798 | 100 |
| 9 | 14,252 | 7,110 | 0.986 | 6,051 | 0.835 | 0.847 | 546 | 261 |
| 10 | 29,242 | 16,437 | 0.990 | 11,227 | 0.756 | 0.847 | 604 | 85 |
| 11 | 23,113 | 14,285 | 0.994 | 7,982 | 0.770 | 0.881 | 606 | 85 |
| 12 | 22,977 | 15,440 | 0.987 | 6,676 | 0.940 | 0.936 | 300 | 518 |
| 13 | 22,195 | 15,340 | 0.992 | 6,669 | 0.977 | 0.979 | 152 | 181 |
| 14 | 23,386 | 16,725 | 0.996 | 6,514 | 0.915 | 0.967 | 42 | 128 |
| 15 | 16,875 | 11,822 | 1.000 | 4,804 | 0.910 | 0.959 | 12 | 66 |
| 16 | 25,513 | 19,755 | 1.000 | 5,519 | 0.924 | 0.974 | 41 | 44 |
| 17 | 31,119 | 24,629 | 1.000 | 6,416 | 0.977 | 0.993 | 13 | 59 |

¹ party `Regierung (ohne Fraktion)` or `sonstige` after inference. In WP 3–5 these are mostly
civil-servant Staatssekretäre answering in the Fragestunde (no party is correct). Before the
Stammdaten the WP 14–17 counts were 127/12/41/46. Check: of MP heads with an id, 0.2% (WP 1: 0.7%)
carry a party the Stammdaten do not list for that MdB and WP — mostly label history (SRP/NR vs
DRP, WAV members listed as fraktionslos) and a few wrong or OCR'd head parties (the party filter
falls back to all same-name candidates when none has the head's party).

All of WP 1–17 parse in ~90 s (17 archives, 3,864 sessions, 369,813 speeches; mostly SQLite).

### Milestone 5 (normalization part): `text::normalized_words` — not wired into metrics

`src/text.rs` (additive): `normalize_text` (letter-spaced emphasis `d i e` → `die`, WP 1–8;
`j a` → `ja`, frequent in WP 10 scans), `normalize_word` (1996 reform ß→ss from
`config/orthography_ss.txt`: 1,213 pairs derived from the corpus — WP 1–13 ß-forms whose ss-form
dominates in WP 16–17 — plus suffix match for unseen compounds; `Buße`-type long-vowel words
excluded by hand; OCR word-initial umlaut loss from `config/ocr_umlaut.txt`: 66 pairs such as
`Offentlichkeit`, `Ubersicht`, `uberhaupt`; `lch`/`ln`/`lhr` → `Ich`/`In`/`Ihr`), and
`normalized_words` = both + `words`. Hyphenation remnants (`ge- glückt`, 0.1–0.5 per 10k tokens)
and inner `I`/`l` confusions (< 0.05 per 10k) are left alone (no safe rule without a lexicon).
Lists are regenerated with the scratch script logic described in their headers.

Effect (`BTVOCAB_DATA=data NORM_WP=10 cargo test --release -- --ignored normalization_effect --nocapture`;
first 3,000 speeches > 1,500 chars by id, MP/government):

| WP | tokens changed | MTLD before → after | diff mean / q05 |
|---|---|---|---|
| 3 | 1.77% | 101.09 → 101.06 | −0.03 / 0.00 |
| 10 | 1.07% | 108.34 → 108.23 | −0.11 / −0.99 |
| 13 | 1.75% | 113.96 → 113.96 | −0.01 / 0.00 |
| 17 | 0.001% | 108.73 → 108.73 | 0.00 / 0.00 |

MTLD is computed within a speech, where spelling is consistent, so the reform spelling barely moves
it; the measurable part is OCR splits (`j a`). The normalization matters for corpus-level
vocabulary (distinctive words, rarity, word lists across eras: `daß` alone is 1.34M tokens in
WP 1–13). It is a no-op on modern text, so it can be applied to all speeches: in
`metrics::speech_metrics` use `text::normalized_words(text)` instead of `text::words(text)` for the
stemmed tokens (and in `words.rs` for distinctive words), then bump `METRICS_VERSION`.

### Agenda titles (SEGMENTER_VERSION 4)

`speech.top_title` feeds the LLM topic classification, so title coverage matters. The title is now
taken from (`oldtext::agenda_title`, `numberless_title`, `toc_titles`):

1. the call line itself (`Ich rufe den Tagesordnungspunkt 15 auf: Beratung des Antrags …`; the call
   may sit at the end of a longer chair paragraph — the call is the last sentence naming an item);
2. the following paragraphs of the chair turn up to the first `— Drucksache …` line (multi-line
   titles; a Drucksache mark inside a paragraph, `(Drucksache 454)`, `(Nr. 3350 der Drucksachen)`,
   Berichterstatter lists, `Nach einer interfraktionellen Vereinbarung …` and similar end the title);
   without a Drucksache line the first paragraph plus lowercase continuations;
3. calls without a number (`Ich rufe auf:` / `Ich komme zur` + `Fragestunde`, WP 1–6): `top_id` NULL,
   title set; bare `Tagesordnungspunkt 26 g:` / `Zusatzpunkt 4:` lines; `wir setzen … fort mit Punkt 1:`;
4. the table of contents (WP 11+ list `Tagesordnungspunkt 2:` + title lines) when the call gave none.

Details: enumerators (`3.`, `a)`, `4 a)`, `ZP 11`, page numbers glued to a line), footnote marks
(`auf:2)`) and cp1252 dashes (`\u{96}`) are handled; votes (`Wir kommen zur Abstimmung zu
Tagesordnungspunkt 24:`), references and chair speech after a colon give no title; weak calls
(no colon, `… auf` / `… zur`) need a real title opening (`Beratung`, `Erste`, `Fragestunde`, …).
An `Aktuelle Stunde` that starts after a Fragestunde (`Wir treten in die Aktuelle Stunde ein`) now
gets its own item (`top_id` NULL, title `Aktuelle Stunde`) instead of inheriting `Fragestunde`.
The call is also taken from the last sentence naming an item (`Damit ist Punkt 5 erledigt. Ich
rufe Punkt 6 auf:` → 6, was 5).

Coverage (`parse --archive --wahlperiode 1-17`, speeches with a non-empty `top_title`):

| WP | speeches | with title before | with title after | distinct titles before → after |
|---:|---:|---:|---:|---:|
| 1 | 13261 | 8332 (63 %) | 10406 (78 %) | 1233 → 1601 |
| 2 | 10415 | 6264 (60 %) | 7279 (70 %) | 810 → 862 |
| 3 | 9212 | 5669 (61 %) | 6744 (73 %) | 488 → 480 |
| 4 | 20839 | 9253 (44 %) | 12603 (60 %) | 527 → 480 |
| 5 | 30981 | 10112 (33 %) | 19111 (62 %) | 485 → 515 |
| 6 | 21548 | 8833 (41 %) | 14799 (69 %) | 382 → 412 |
| 7 | 29014 | 12404 (43 %) | 23780 (82 %) | 604 → 645 |
| 8 | 25603 | 8280 (32 %) | 22357 (87 %) | 569 → 614 |
| 9 | 14252 | 3623 (25 %) | 11073 (78 %) | 256 → 290 |
| 10 | 29242 | 14689 (50 %) | 24424 (84 %) | 686 → 802 |
| 11 | 23113 | 11399 (49 %) | 22195 (96 %) | 842 → 1037 |
| 12 | 22979 | 13279 (58 %) | 22265 (97 %) | 1034 → 1208 |
| 13 | 22196 | 12767 (58 %) | 21509 (97 %) | 1010 → 1165 |
| 14 | 23357 | 11589 (50 %) | 19158 (82 %) | 726 → 1109 |
| 15 | 16875 | 13770 (82 %) | 15401 (91 %) | 851 → 914 |
| 16 | 25513 | 21463 (84 %) | 22117 (87 %) | 1496 → 1524 |
| 17 | 31119 | 28332 (91 %) | 28655 (92 %) | 1934 → 1997 |
| all | 369519 | 200058 (54 %) | 303876 (82 %) | |

(Speech counts differ slightly from before: the new agenda boundaries split a few speeches
differently, −0.1 %.) Distinct titles drop in WP 3–4 because former "titles" that were really chair
sentences are gone. Spot check, 90 random (speech, title) pairs from WP 1, 5, 8, 11, 14 compared
with the raw text: about 94 % exactly right, about 97 % usable; errors found and mostly fixed:
trailing chair sentences (`Es liegt ein Entschließungsantrag vor`), `4 a)` enumerators, titles of
items a)+b) joined for one id, a dash-less `Drucksache` mark. Known remaining: speeches in the
Aktuelle Stunde or a debate after the item's call keep the stale `top_id`/title when the chair does
not announce a new item (pre-existing id behaviour); title of the first sub-item `a)` only is
exact, `b)` speeches share it. WP 18 validation unchanged (speeches recall 0.9954, precision 0.9694).

### Known issues / next steps

- Written annex statements without a head (WP ≤ 13 "Schriftliche Erklärung des Abgeordneten X …",
  "Schriftlicher Bericht") are not stored; they were never spoken.
- Government speakers who are not MPs have no id; their party stays `Regierung (ohne Fraktion)`
  (WP 3–5: 1–4k per WP, mostly Fragestunde answers by civil servants).
- The ToC parser does not read the WP 15–17 ToC layout (validation there relies on WP 18 vs XML).
- Surnames with OCR damage of more than one edit stay unresolved; common surnames without first
  name/Ort in the head (WP ≤ 11: `Müller (SPD)` with two SPD Müllers in the WP) stay NULL.
- Hand-checks (acceptance criterion 3) done by reading speech lists and texts of 1/33, 10/17 and
  13/75 (turn boundaries, captions, interjections correct); WP 5 and 16 not yet.
- Party families for era comparisons (plan) are not implemented in the analysis.

# Fact-checking: implementation plan (with measured pilot)

Status (2026-11-30): **plan + measured pilot + preview page**. Expands §2 of
[factcheck-emotion.md](factcheck-emotion.md). Code so far: `src/claims.rs` (`btvocab claims pilot|estimate`),
preview page `#/faktencheck` (`web/factcheck.js`, not linked in the navigation).

Ground rule (unchanged): **no honesty ranking of parties or people.** Published are (1) fact density, which
needs no verdicts, and (2) individual verdicts with a citable source after human review. Aggregate
accuracy is published only from a **random, stratified review sample** (see §5), never from
cherry-picked or fact-checker-selected claims.

---

## 1. Pilot: what was measured

`btvocab claims pilot` sends whole speeches to `google/gemini-2.5-flash` via OpenRouter (temperature 0)
with the extraction prompt in `src/claims.rs` (prompt v1). The sample is fixed and deterministic
(hash of the speech id): 2 speeches each of AfD, Union, SPD, Grüne, Linke (WP 21) and FDP (WP 20),
plus one WP 17 (SPD) and one WP 11 (Union) speech from the text archives; MPs only, 300–1,500 words.
The exact charge per request comes from OpenRouter (`usage.cost`); tokens from `usage`.

**28 requests in total (14 speeches × 2 reasoning settings), billed $0.18.**

| | reasoning `none` | reasoning `low` |
|---|---|---|
| Words in the 14 speeches | 9,635 | 9,635 |
| Prompt tokens | 21,083 | 21,083 |
| Completion tokens (hidden reasoning included) | 8,040 (0) | 58,255 (41,929) |
| Billed | **$0.026** | $0.152 |
| Time, sequential | 38 s | 236 s |
| Claims found | 75 (**7.8 per 1,000 words**) | 172 (17.9 per 1,000 words) |
| Quotes found verbatim in the speech | 99 % | 90 % |
| Numeric / statistical claims | 44 % | 27 % |

Per-speech fits (least squares, both settings):
- prompt tokens = 404 + **1.60 × words** (system prompt ≈ 400 tokens; German speech text ≈ 1.6 tokens
  per word, not the 1.4 assumed in factcheck-emotion.md §3).
- completion tokens: `none` = 55 + 0.76 × words; `low` = 3,106 + 1.53 × words (the reasoning budget
  of ≈ 3,000 tokens is spent on almost every speech, whatever its length).
- seconds: `none` = 0.5 + 0.0032 × words; `low` = 14.2 + 0.0039 × words.

**Quality, first look (manual, 2 speeches compared in detail):** both settings find the same core
numbers. `low` splits more finely (one claim per number or per sub-statement) and adds situation
descriptions ("Syria has no medical care"); `none` merges related numbers into one claim. So
**fact density depends on how claims are cut up.** Prompt v2 must define the unit (see §3), and
densities are only comparable within one model + prompt version. Visible false positives in both:
personal anecdotes ("Als ich diesen Antrag las …") typed as events; descriptions of an opponent's
motion ("Sie wollen § 304 StGB …") are borderline (checkable against the Drucksache).

## 2. Cost, tokens and runtime for the full corpus (extrapolated from the pilot)

Applied to the real word counts of the analysis population (speeches ≥ 50 words, chair-free,
de-duplicated, government speeches included), with list prices $0.30 / $2.50 per 1M tokens
in/out, 8 parallel requests:

| Scope | Speeches | Words | Tokens in / out (`none`) | Cost `none` | Cost `low` | Runtime `none` (`low`) | Expected claims (`none`) |
|---|---|---|---|---|---|---|---|
| WP 18–21 (2013–today) | 83,956 | 46.7 M | 109 M / 40 M | **$132** | $863 | 6.7 h (48 h) | ≈ 363,000 (≈ 160,000 numeric) |
| WP 1–17 (1949–2013) | 237,697 | 154.3 M | 343 M / 130 M | $427 | $2,540 | 21.5 h (5.7 d) | ≈ 1.2 M |
| All 1949–today | 321,653 | 201.0 M | 452 M / 169 M | $559 | $3,404 | 28 h (7.7 d) | ≈ 1.56 M |
| Ongoing per month | ≈ 730 | 0.3 M | 0.8 M / 0.3 M | **$0.95** | $7.16 | 3 min | ≈ 2,500 |

Notes:
- Reproduce: `btvocab claims estimate [--reasoning low|none] [--concurrency N]`; writes
  `data/claims_pilot.json` (also used by the website). Uncertainty: the pilot is 14 speeches →
  treat as ± 30 %; output length varies more than input length.
- Input is ≈ 75 % of the `none` bill, so cheaper input helps most. Options to evaluate: Google's own
  Batch API for Gemini (advertised as 50 % off, results within 24 h; would need a second client —
  check terms and prices before relying on it), or a cheaper model for the first pass. Prompt caching
  does not matter (the shared prefix is only ≈ 400 tokens).
- Compared with the earlier desk estimate (factcheck-emotion.md §3: claims WP 18–21 ≈ $7 Haiku /
  $290 Opus 5.5 in batch), Gemini 2.5 Flash without reasoning sits in between, at **≈ $132**.
- Recommendation: start with WP 18–21, reasoning `none`, prompt v2, **after** the human validation
  in §3 shows its recall is acceptable. Historical WPs only after that (OCR text, other register).

## 3. Claim extraction (feeds fact density and Tiers B/C)

Unit: **one checkable proposition** = one subject, one predicate, one time reference. Lists of
numbers about the same subject and time are one claim (as `none` does now); different subjects are
separate claims. Prompt v2 additions: exclude personal anecdotes and the speaker's perception;
type "description of a motion/bill" as `rechtlich` with the Drucksache as source; add structured
fields for Tier B: `quantity`, `unit`, `ref_time`, `ref_area`.

**Prompt v2 implemented (2026-11-30)** — `claims --prompt-version 2` (`SYSTEM_V2` in src/claims.rs): the unit
rule above, explicit exclusions (intentions/goals, causal attributions, anecdotes, procedural steps),
"each claim only once", and the fields `quantity`, `unit`, `ref_period`, `ref_area`. `ref_period` is the
period the claim refers to — the basis for judging truth by the period of the data, not by the
publication date of a source. First draft had a repetition loop (Gemini at temperature 0 emitted one
claim 21×; 22 duplicates in 2 of 44 speeches) → fixed in the prompt and with `dedupe()` before storing
(all models and versions); rerun. Gemini 2.5 Flash, reasoning off, same 14 pilot speeches:

| | v1 | v2 |
|---|---|---|
| claims / 1,000 words | 7.8 | 9.5 |
| quotes verbatim | 99 % | 93 % |
| numeric share | 44 % | 35 % |
| WP 18–21 cost | ≈ $132 | ≈ $213 (extra output fields) |

Spot check: anecdotes ("als ich den Antrag las") and intentions ("an 100 Mrd. herangehen") are gone in v2;
procedural steps slipped through once (now excluded). Which version is better is decided by the gold set.

**Gold set (ready for labelling):** `btvocab claims gold-export` → `data/gold/label.html` (offline page;
blind — no speaker or party shown; autosave in the browser; CSV export) and `data/gold/gold_sentences.csv`.
30 speeches disjoint from pilot and alpha sets: WP 21 5 × AfD/Union/SPD/Grüne/Linke, WP 20 3 × FDP, 2 × BSW;
MPs, 300–1,200 words; 17,600 words, 1,191 sentences. Gemini v1 and v2 extractions of these speeches
are stored (not shown on the page). After labelling: save the export as `data/gold/gold_labels.csv` and run
`btvocab claims gold-eval` → sentence-level precision / recall / F1 for every extraction run.

Validation before the full run (≈ 4–5 h of human time):
1. Hand-label 30 speeches (stratified by party, ≈ 20,000 words): mark every checkable claim.
2. Compute precision/recall of `none` and `low` against the hand labels; report them on the methods page.
3. Choose the setting; publish the error rates next to the fact-density chart.

Storage (new tables, same pattern as `llm_label`):
- `claim(claim_id, speech_id, model, prompt_version, idx, quote, claim, type, numeric, source_hint,
  quantity, unit, ref_time, ref_area, verbatim)`; one row per claim; `verbatim = 0` triggers a fix-up
  (fuzzy match back to the speech text, otherwise drop the quote).
- `claim_run(speech_id, model, prompt_version, prompt_tokens, completion_tokens, cost, seconds)` so a
  speech with zero claims counts as processed.

## 4. Fact density (always publishable)

- Per speech: claims / words × 1,000. Per WP × party: speaker-level mean with 95 % speaker-cluster
  bootstrap CI, same machinery as MTLD (`stats::speaker_bootstrap`). Also by claim type (stacked
  shares) and the numeric share.
- **Government vs opposition, pooled** (new, see §6): the same metric for the two blocs.
- Controls shown alongside: topic (CAP topic of the agenda item, already labelled), speech length,
  government role. Budget debates are number-heavy, so within-topic comparison (like the emotions
  page) is the fair one.
- Website: `#/faktencheck` (preview built): dot plot per party with CIs, bloc comparison, trend over
  WPs, claim browser with filters (party, type, WP), every claim linked to its Plenarprotokoll PDF.

## 5. Verdicts: three tiers

### Tier A — professional fact-checks (ClaimReview)
- **Discovery (decided 2026-11-30: no Google API key):** each outlet's own feeds and archive pages —
  CORRECTIV.Faktencheck, dpa-Faktencheck, BR24 #Faktenfuchs, tagesschau faktenfinder, AFP Faktencheck.
  Fetch the RSS/sitemap incrementally (polite rate, cache by URL), then read the **ClaimReview JSON-LD**
  embedded in each article (`<script type="application/ld+json">`, schema.org `ClaimReview`: `claimReviewed`,
  `itemReviewed.author` = claimant, `itemReviewed.datePublished`, `reviewRating.alternateName`, `url`). Articles
  without markup: keep only those whose title/teaser names an MdB, extract claimant/claim/rating with the
  LLM backend (§10), mark as "unstrukturiert". Filter early: claimant must match an MdB name and the article
  must mention "Bundestag"/"Plenum"/"Rede".
- **Linking to speeches:** claimant → MdB via Stammdaten names (incl. name variants);
  candidate speeches of that person within claimDate ± 14 days; score = fuzzy quote similarity
  (normalised tokens) between the ClaimReview text and each speech sentence; top candidate → LLM
  check "same statement?" → **human confirmation of every link** (status *In Prüfung* until then).
  Only statements made in the Bundestag are linked; talk-show claims are out of scope.
- **Rating normalisation:** map `textualRating` (free text: "Falsch", "Größtenteils falsch",
  "Fehlender Kontext", …) to *bestätigt / ungenau / widerlegt / nicht prüfbar* with a curated table;
  always display the outlet's original rating and link; never copy article text (licence).
- Table `factcheck_external(id, publisher, url, claimant, claim_date, text, rating_orig, rating_norm,
  speech_id, match_score, match_status, reviewed_by, reviewed_at)`.
- Expect tens to a few hundred links in total → individual cases only, no aggregates (fact-checkers
  choose what they check).

### Tier B — numeric claims vs official statistics (human review queue)
- **Series catalogue** `config/series.toml`: ≈ 50 series that cover most numeric claims, each with
  provider, table id, unit, frequency, and API call — e.g. Destatis GENESIS 61111-0001 (VPI),
  12411-0001 (population), 81000-0001 (GDP), 71321-0001 (public debt), 12211 (Mikrozensus); BA labour
  market statistics; BAMF asylum figures; Bundesbank time series (interest rates, Target2, debt);
  Eurostat for EU comparisons; Bundeshaushalt (bundeshaushalt.de) for budget lines.
- **Mapping:** an LLM call per numeric claim, constrained to the catalogue ids (JSON enum), extracts
  series id + filters + reference period; anything outside the catalogue → "manual".
  Pilot share of numeric claims: 44 % → ≈ 160,000 in WP 18–21. Estimated mapping cost with Gemini 2.5 Flash
  (≈ 1,600 input tokens incl. the catalogue, ≈ 60 output): ≈ $0.0006 per claim → ≈ $100; ≈ $30 when 5 claims
  share one request. Not measured yet.
- **Comparison:** fetch the value for the reference period; tolerance from the stated precision
  ("rund 3 Millionen" → ± 5 %, "5,9 Prozent" → ± 0.2 pp, "über X" → one-sided). **Vintage rule:**
  judge against the data available on the speech date; official series get revised (example: 2022
  inflation 7.9 % → 6.9 % after the base-year change). Use press-release archives or real-time
  datasets (Bundesbank) where available; otherwise flag "revidiert seit der Rede".
- The automatic comparison is only a **suggestion** in the queue; the verdict is always human.
- **Review queue:** local tool `btvocab review serve` (localhost only, never deployed) writing to
  `claim_review(claim_id, verdict, source_url, source_value, note, reviewer, second_reviewer, at)`.
  The preview page shows the intended form. Rules: every verdict needs a source URL and the value;
  *widerlegt* needs a second reviewer and triggers a message to the MP's office with 7 days to respond
  before publication; corrections are logged publicly.
- **Sampling for aggregates:** draw a **random sample stratified by bloc and party** (e.g. 500
  government + 500 opposition numeric claims per WP, ≈ 35 h at 2 min per claim). Only from such a
  sample may shares (confirmed / imprecise / refuted) be published, with Wilson CIs and the
  statement "covers numeric claims only". Claims reviewed for other reasons (salience, Tier A) are
  shown individually but never enter the aggregate.

### Tier C — LLM triage (internal only)
- Purpose: order the queue, not judge. An LLM (optionally with web search; billed per search, cap it)
  scores salience (headline-worthy, repeated by several speakers) and difficulty, and drafts a note
  for the reviewer. Output never leaves the review tool; no Tier C text is published.
- Cost is small if limited to the review candidates (a few thousand claims ≈ a few dollars plus
  search fees).

## 6. Government vs opposition, pooled

In addition to party-vs-party, every fact-check metric gets a **direct pooled comparison of the
two blocs**:

- **Bloc of a speech** = the coalition on the speech date (`config/coalitions.csv`,
  `interactions::bloc_on`); a party that changes sides mid-WP (FDP in Nov 2024) is counted per speech.
  Three groups: *Koalitionsfraktionen* (MPs of governing parties), *Regierungsmitglieder* (ministers,
  state secretaries: `role_kind = 'regierung'`), *Opposition*. Default comparison: coalition MPs vs
  opposition MPs; government members shown as a third bar (they present official numbers, which
  would otherwise flatter the government side). fraktionslos excluded.
- **Pooled** = sum of claims / sum of words over all speeches of the bloc (a big party weighs by its
  speaking share), plus a speaker-mean variant; 95 % CI from a speaker-cluster bootstrap within the bloc.
- Per WP and as a trend; the strongest evidence is **within-party role changes** (Union opposition
  WP 20 → government WP 21; SPD, Grüne, FDP likewise), shown as paired dots.
- Verdict aggregates per bloc come only from the stratified random sample (§5); with 500 claims per bloc
  the CI half-width for a share is ≤ ± 4.4 pp.
- Implemented now: `density_by_bloc` in `claims_pilot.json` and the "Regierung gegen Opposition
  (gepoolt)" chart on the preview page (pilot: government 8.0 vs opposition 7.6 claims per 1,000 words,
  7 speeches each — not meaningful yet).
- The same pooled bloc row would be cheap to add to the other metrics (MTLD, emotions) in `export`;
  proposed as a follow-up.

## 7. Website (`#/faktencheck`, preview built)

Sections, in order: preview banner → fact density per party → **government vs opposition pooled** →
claim types → verdict examples with status badges (*Bestätigt, Ungenau, Widerlegt, In Prüfung*,
plus *Ungeprüft* as the honest default) and citable sources → claim browser (real pilot claims, all
*Ungeprüft*) → review queue prototype (stored only in the browser, CSV export) → measured cost
table → limits and personality rights.

Personality rights in the preview: verdict badges appear **only on fictional examples** (fictional MP
"Erika Beispiel", real statistics). Real speakers appear only with *Ungeprüft* and their verbatim quote
plus a protocol link. The page is not in the navigation; note that `deploy/update.sh` publishes
whatever is in `build/site`, so it is reachable by URL once deployed.

## 8. Milestones

1. Prompt v2 + validation of extraction on 30 hand-labelled speeches (≈ 4–5 h human, < $1 LLM).
2. Full extraction WP 18–21 (`none`, ≈ $132, ≈ 7 h) → `claim` table → fact density with CIs,
   bloc comparison and within-topic control on the website (replaces pilot data).
3. Tier A: Fact Check Tools API ingestion + linking + human confirmation.
4. Tier B: series catalogue (top 50), mapping (≈ $30–100), comparison, local review tool; stratified sample.
5. Publish reviewed claims and sample-based aggregates; correction process live.
6. Optional: historical WPs (≈ $427), Tier C triage.

## 9. Decisions (Sebi, 2026-11-30)

- **Named verdicts: yes.** The site is mainly for personal interest, not a broad public. Verdicts may
  name MPs; the page carries a **KI-Hinweis** (done). Kept: verdicts only by humans with a source.
- Model / reasoning / backend: **decide after the tests** (§3 validation, §10 claude -p comparison).
- **No Google Fact Check Tools API key** → Tier A from outlet feeds + ClaimReview JSON-LD (§5).
- **Page linked in the navigation** (done).
- Open: budget for the full WP 18–21 run (≈ $132 via OpenRouter, or subscription via §10).

## 10. Backend test: `claude -p` with Haiku (Claude subscription)

Sebi's idea (2026-11-30): use the Claude Code CLI in headless mode as the LLM backend, so long runs are
covered by the subscription instead of per-token billing. Implemented in `src/claudecli.rs`:
`claude -p --model haiku --output-format json --system-prompt … --json-schema … --tools "" --strict-mcp-config
--no-session-persistence --setting-sources ""`, run in an empty folder (`data/claude-cli/`). Our system prompt
replaces Claude Code's (overhead ≈ 650 tokens). `--bare` is not usable (it disables subscription login).
Model behind the alias: `claude-haiku-5-5`. Commands: `btvocab claims cli --batch N`, `btvocab claims verify`.

### Extraction, same 14 speeches (measured; "cost" = API list-price equivalent, nothing billed)

| Variant | Calls | Tokens in / out | Equiv. cost | Time (sequential) | Claims / 1,000 words | Verbatim | Numeric |
|---|---|---|---|---|---|---|---|
| Haiku, 1 speech per call | 14 | 243k / 80k | $0.064 | 303 s | 12.1 | 96 % | 38 % |
| Haiku, 5 per call | 3 | 41k / 36k | $0.025 | 124 s | 9.4 | 99 % | 46 % |
| Haiku, 14 per call | 1 | 37k / 27k | $0.021 | 93 s | 7.7 | 97 % | 49 % |
| Gemini 2.5 Flash, none (OpenRouter, billed) | 14 | 21k / 8k | $0.026 | 38 s | 7.8 | 99 % | 44 % |

Findings:
- **Works**: valid structured JSON in every call, quotes almost always verbatim, all speeches of a batch returned.
- **One speech per call is wasteful**: structured output needs 3–4 turns (schema retries), and each turn re-sends
  the conversation → ≈ 6× the input tokens. From 5 speeches per call on it is 2 turns.
- **Large batches lose claims**: 12.1 → 9.4 → 7.7 per 1,000 words for 1 → 5 → 14 speeches per call (the model
  gets terser per speech). **Recommended: 5 speeches per call**, then validate recall on the hand-labelled set (§3).
- Extrapolated to WP 18–21 at 5 per call: ≈ 200 M input + 176 M output tokens (≈ $123 at API list price),
  ≈ 7 days sequential, ≈ 21 h at 8 parallel processes. **Unknown: whether the subscription's usage limits
  allow this volume** — run it as a resumable job in daily slices and watch `/usage`. Monthly updates
  (≈ 730 speeches ≈ 150 calls) are small. Check that this kind of automated use fits the subscription terms.
- Throughput: ≈ 75 words/s per process (Gemini via OpenRouter ≈ 250 words/s).

### Tier C test: verdict suggestions with web search (6 numeric claims, one call)

`btvocab claims verify`: Haiku with WebSearch/WebFetch, 10 turns, 53 s, 46k in / 7k out (≈ $0.085 equivalent).
Results (speech of 9 Oct 2025 on Syria, manually reviewed):
- Useful: it found relevant figures (SOHR, UNHCR) and wrote clear notes; "nicht prüfbar" when a part was unsourced.
- **2 of 6 suggestions methodically wrong**: Turkey "3.1 million" rated *widerlegt* with figures from
  Nov/Dec 2025 (after the speech; violates the vintage rule), and the "Assad fell in Dec 2024" claim was
  "confirmed" with evidence that belongs to the next claim. Sources mostly secondary (Wikipedia, news).
- Consequence: Tier C stays a **research aid in the review queue** (shown as "KI-Vorschlag", never as a
  verdict). Prompt v2 for Tier C: put the speech date first and reject sources published after it, one
  claim per call or strict per-id evidence, require primary sources from the catalogue (§5).
- Note: the CLI reports `web_search_requests = 0` although sources were fetched (Claude Code's own
  WebSearch/WebFetch tools are not counted as server tools); count turns instead.

### Tier C run, check prompt v2 (all 75 pilot claims, 2026-11-30)

Sebi's request: check all claims, search sources by reputation, and end each result with a self-critical
confidence in %. `btvocab claims check` (check v2, table `claim_check`): source tiers *amtlich >
wissenschaftlich > etablierte Medien > sonstige* (Wikipedia etc. only as a pointer), speech date as the
reference (ignore later data), evidence strictly per claim id, `confidence` 0–100 + `confidence_reason`.
3 claims of the same speech per call, 3 parallel `claude -p` processes.

- Volume: 75 claims, 27 calls, ≈ 3.0 M input tokens (fetched web pages) + 0.21 M output, ≈ $2.68 at API
  list price (subscription: nothing billed), ≈ 11 min wall time. ≈ 40,000 input tokens per claim →
  checking every numeric claim of WP 18–21 (≈ 160,000) would be ≈ 6 billion tokens: **only for samples
  and selected claims**, not the whole corpus.
- Suggestions: bestätigt 20 (mean confidence 74 %), ungenau 28 (52 %), nicht prüfbar 24 (47 %),
  widerlegt 3 (53 %). Confidence ≥ 70 %: 21 claims. Sources cited: 83 amtlich, 8 wissenschaftlich,
  32 Medien, 35 sonstige.
- Manual review of the Syria speech (10 claims) and all three *widerlegt*: v2 fixed the v1 problems —
  later data explicitly excluded (e.g. UN figures from 2026), Turkey judged with UNHCR data of Oct 2025,
  evidence per claim. The confidence reasons are honest ("PDF not readable (403)", "only search snippet").
- But all three *widerlegt* are doubtful: CPI "+20.5 % in five years" — the August 2020 index was
  derived, not read (the speaker may be right); home ownership 43.5 % — a definitional question
  (persons vs households, Pestel estimate) → rather *ungenau*; flax retting 1953 — a single local
  newspaper article (confidence 40 %). **AI "widerlegt" must never be shown without human review.**
- Practical rule for the review queue: sort by confidence; ≥ 70 % with an official source = fast human
  confirmation; < 50 % or *widerlegt* = full manual research.

## 11. Prompt iterations for the check (2026-11-30)

Goal (Sebi): iterate the check prompt so that confidence rises **because the research gets better**,
not synthetically. Measures that do not depend on the model's self-report:

- `btvocab claims audit`: we fetch every cited URL ourselves (`source_cache`) and look for the stated
  value and the verbatim `evidence_quote` in the page text (HTML; PDFs are counted but not parsed).
  **Fair evidence** = found in a tier 1–3 source published **up to the speech date**.
- **Rubric confidence**, computed by us from the facts the model reports (best source tier, read in full,
  source fits the speech date/period, derived values, independent sources); **audited confidence** =
  min(model, rubric), capped at 50 % without fair evidence. Confidence means exclude "nicht prüfbar".
- Calibration: share with fair evidence per model-confidence bucket.

Dev set: the 33 numeric claims of the pilot (Gemini extraction), same claims for every version.

| Version | Change | Fair evidence | Quotes found | amtlich | after speech | Model / audited conf. | widerlegt |
|---|---|---|---|---|---|---|---|
| v2 | reputation tiers + confidence (baseline) | 55 % | – | 55 % | 13 % | 55 / 53 % | 3 |
| v3 | open sources, verbatim quotes, checklist, strict "widerlegt" | 58 % | 94 % | 39 % | 10 % | 54 / 35 % | 0 |
| v4 | HTML fallbacks, ≥ 3 searches, checklist about research not claim | 61 % | 94 % | 54 % | 10 % | 53 / 44 % | 0 |
| v5 | v4, **one claim per call** | 76 % | 94 % | 48 % | 23 % | 52 / 44 % | 0 |
| v6 | v4 + sources only up to speech date | 61 % | 95 % | 47 % | 6 % | 55 / 40 % | 0 |
| v7 | v4 + later sources only as marked context | 53 % | 94 % | 50 % | 24 % | 58 / 44 % | 1 |
| v8 | **replicate of v5** (identical) | 58 % | 89 % | 42 % | 29 % | 55 / 41 % | 0 |
| Sonnet (v4) | stronger model | 48 % | 100 % | 58 % | 19 % | 65 / 52 % | 0 |

Findings:
- **Run-to-run noise is large**: v5 and its identical replicate v8 differ by 18 points in fair evidence
  (verdicts agree 31/33). With 33 claims the 95 % interval of a share is ≈ ± 16 points, so the
  evidence differences between v3–v8 are within noise. No version after v4 is demonstrably better.
- **Robust improvements v2 → v3+** (in every run): no premature "widerlegt" (manual review of 11
  disagreements: v2's three "widerlegt" were wrong or premature; v3/v4 judged them "ungenau"/"nicht prüfbar"),
  verbatim quotes 89–95 % genuine, and claims with model confidence ≥ 70 % had fair evidence in 100 %
  of cases in every v3+ run (n = 4 per run — small).
- **Confidence did not inflate**: model confidence stayed at 52–58 % across all versions. The rise of the
  audited confidence from v3 (35 %) to v4 (44 %) comes from a fairer rubric (v3 penalised the finding
  "definition differs" as if it were weak research) — a measurement change, not a better model.
- **Date instructions backfire with Haiku**: stricter wording (v6, v7) made it give up more often
  ("nicht prüfbar" 10–13) without reducing errors. Better solved on our side: the audit only counts
  evidence up to the speech date, and the page marks later sources.
- **Sonnet** reads more in full (65 %) and is more decisive (model 65 %), but cites ≈ 1 source per claim,
  so less evidence is confirmed; not worth the larger subscription share.
- Choice for the alpha: v4 prompt, one claim per call (= v5). ≈ 67,000 input tokens per claim
  (≈ $0.06 at API list price; subscription: nothing billed).
- Next lever (not done): more claims in the dev set (≥ 100) or repeated runs, so differences of
  ≈ 10 points become measurable; a human-reviewed gold set for verdict accuracy.



## 12. Alpha run and faithfulness gate (2026-11-30)

Alpha set `latest:3` (15 newest debate speeches, 5 Fraktionen, Haiku batch5 extraction, 116 claims), check
v5 (Haiku + WebSearch/WebFetch, one claim per call, 100 calls after resuming from the 5-hour limit):
bestätigt 35, ungenau 53, nicht prüfbar 23, widerlegt 5; audit evidence 93 %, model confidence ≥ 70 % → evidence 100 % (n = 37).

**Spot check of the 40 claims that passed the first gate:** bestätigt/ungenau were mostly sound, but 4 of 5
"widerlegt" were wrong *because of the extraction*, not the check: a rhetorical question turned into a
statement ("Wo bleiben die 1,5 Mrd.?" → "1,5 Mrd. sind vorgesehen"), an invented date ("in weniger als zwei
Wochen" → "Landtagswahl am 8. Dezember", twice), and a dropped scope ("von der frühen Bildung bis zur
Weiterbildung … rund 5 Mrd." compared against Destatis' total education budget of 10 Mrd.).

→ **`claims faithful`** (src/claims.rs `faith_cli`): Haiku via claude -p, no tools, one call per speech with the full
text: per claim `asserted` (own factual assertion, not a question / demand / irony / someone else's position)
and `faithful` ja / teilweise / nein (added details, dropped scope, unresolved references → teilweise). ≈ $0.03
for 116 claims. The alpha page shows a claim only if asserted and faithful = ja; failed claims show a warning
with the corrected wording. Result: 71 of 116 pass; all 5 "widerlegt" are filtered out; 28 claims shown
(AfD 2, Grüne 10, Union 4, Linke 7, SPD 5). The prompt was tightened twice on these examples (scope, self-containment) —
it is tuned on the alpha set itself, so its precision must be confirmed on the gold set; it is strict (also flags
harmless additions like a first name or an inferred year), which costs coverage, not correctness.

Lessons: the dominant error source for "widerlegt" is extraction drift, so (1) extraction v2 should be evaluated with the
gold set before a larger run, and (2) check prompt v9 should get the surrounding sentences, not only quote + claim.

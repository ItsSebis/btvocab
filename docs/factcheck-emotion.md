# Plan: fact-checking and emotional argumentation

Status: plan only (2026-11-29). Nothing implemented yet. Decisions needed are listed at the end.

## 0. Framing — what can and cannot be measured

**"Which party is most honest" cannot be measured reliably by an automated pipeline**, and the
website should not claim it:

- Most of a speech is opinion, evaluation, prediction or demand ("Wir müssen …") — not checkable.
- Automated claim verification still has high error rates, especially for German, for context-
  dependent claims, and for claims about the future or about intent.
- Professional fact-checkers choose *what* to check (selection bias): counts of "false" verdicts
  reflect their editorial focus as much as the speakers.
- Publishing "Party X lies most" from a noisy pipeline would be unfair to the people named and a
  legal risk (Persönlichkeitsrecht; untrue factual assertions about identifiable people).

So the plan measures **transparent, per-claim evidence**, never a single honesty score:
1. How many *checkable factual claims* a party makes (fact density) — measurable, neutral.
2. Verdicts **only** where there is a citable basis: an existing professional fact-check, or an
   official statistic that a human reviewer confirmed. Every verdict links its sources.
3. Results shown as counts with uncertainty and the selection-bias caveat, never as a ranking.

Emotional argumentation, by contrast, **is** well-established and measurable (validated
dictionaries and models for German parliamentary speech exist), so that part can ship fully.

## 1. Emotional argumentation (feasible, recommended first)

### 1a. Dictionary baseline — ed8
- **ed8** (Widmann & Wich 2022, *Political Analysis*): German dictionary for 8 discrete emotions
  (anger, fear, disgust, sadness, joy, enthusiasm, pride, hope), built for and validated on
  German political text incl. parliamentary speech. Replication data: Harvard Dataverse
  doi:10.7910/DVN/C9SAIX; YAML version in the authors' "3x8emotions" repository.
  **Verify the licence of the dictionary files before redistributing** (the article is CC BY 4.0;
  the files may differ). If it is not redistributable, `btvocab` downloads it at runtime.
- Implementation: `src/emotion.rs` — lemma/stem matching on our tokens (dictionary entries have
  wildcards), per speech: rate per 1,000 tokens for each emotion + "negative" (anger, fear, disgust,
  sadness) and "positive" (joy, enthusiasm, pride, hope) aggregates. Store in `metrics_emotion`.
  Cost: free, seconds for the full corpus.
- Report per party × WP with speaker-bootstrap CIs (same machinery as MTLD).

### 1b. Validation / upgrade with an LLM
- Dictionaries miss negation, irony and context. Validate on a stratified sample
  (e.g. 2,000 sentences, balanced by party and WP) classified by an LLM *and* hand-labelled by you
  on ~200 of them → report agreement (dictionary vs LLM vs human) on the methods page.
- If the LLM is clearly better, classify at sentence level for the whole corpus via the Message
  Batches API with structured output (`{emotions: [...], intensity: 0–3, appeal_type: ...}`).

### 1c. "Argues with emotional topics" — topic × emotion
The question has two parts that must be separated, or topic and party get confounded:
1. **Which topics are emotional?** Classify each agenda item (`speech.top_title`, available from
   the XML for WP 18+; a few thousand unique titles) into policy areas, e.g. the Comparative
   Agendas Project (CAP) major topics, using an LLM once per unique title (cheap). The emotional
   level of a topic = mean emotion rate of *all* parties' speeches in it.
2. **Per party:** (a) share of its speaking time on high-emotion topics (agenda choice), and
   (b) its emotion rate *within* each topic compared with other parties on the same topic
   (style). (b) is the fair comparison; (a) shows topic focus.
- Website: a party × topic heatmap of emotion rates (within-topic comparison), and a bar chart of
  time spent on high-emotion topics. Always with the government/opposition note.

Optional additions: fear appeals and "us vs. them"/anti-elite language via an existing German
populism dictionary (e.g. Gründl 2022) — same pipeline.

## 2. Fact-checking (three tiers, decreasing certainty)

### Tier A — existing professional fact-checks (publishable)
- Sources: German fact-checkers that publish ClaimReview markup (to verify per outlet: CORRECTIV.
  Faktencheck, dpa-Faktencheck, BR24 #Faktenfuchs, ARD-faktenfinder, AFP Faktencheck).
  Discovery via the **Google Fact Check Tools API** (`claims:search`, API key required; check
  whether a language/publisher filter exists — not confirmed) plus each outlet's own archive/RSS.
- Match a fact-check to a speech only if it explicitly refers to a Bundestag speech/statement by
  that speaker (name + date ± 7 days + quote similarity); human-confirm every match.
- Output: per speech, linked verdict + source. Expect **small coverage** (tens to a few hundred
  claims), so: show individual cases, no party ranking.

### Tier B — numeric claims vs official statistics (publishable after human review)
- LLM extracts checkable claims with structured output: `{quote, claim_type (statistic|
  historical|legal|quote), entity, quantity, unit, time, location, checkable: bool}`.
- For statistical claims, map to an official series (Destatis GENESIS-Online API,
  Bundesagentur für Arbeit, Bundesbank, Eurostat) and compare with a tolerance band
  (rounding, different base years). Verdicts: *bestätigt / ungenau / widerlegt / nicht prüfbar*.
- **Human review queue** (small local web UI or CSV) before anything is published; record the
  reviewer decision and sources. Publish only reviewed claims.
- Aggregate (with caveats): per party, share of *reviewed statistical* claims that were
  confirmed — explicitly labelled as covering only that claim type.

### Tier C — open-domain LLM verification with web search (research only)
- An LLM with web search can draft assessments for other claims. Error rates are too high to
  publish as verdicts about named politicians; use it only to **triage** claims for human review
  (Tier B queue), never as a public result.

### Always publishable without verdicts
- **Fact density**: checkable factual claims per 1,000 tokens per party × WP (from the Tier B
  extraction), and the mix of claim types. Neutral and interesting by itself.

## 3. Cost estimate (rough, WP 18–21, ~86k speeches, ~51M words ≈ 70M input tokens)

Prices from the current Claude model table ($/1M tokens, input/output): Claude Opus 5.5 $4/$20
(default), Claude Haiku 5.5 $0.10/$0.50. Message Batches API: 50% off, results within 24 h.

| Job | Input | Output | Opus 5.5 (batch) | Haiku 5.5 (batch) |
|---|---|---|---|---|
| Topic coding of unique agenda titles (~5k) | ~1M | ~0.1M | ~$3 | < $0.10 |
| Emotion validation sample (2k sentences) | ~0.3M | ~0.1M | ~$2 | < $0.05 |
| Emotion classification, full corpus (sentence level) | ~70M | ~10M | ~$240 | ~$6 |
| Claim extraction, full corpus | ~70M | ~15M | ~$290 | ~$7 |

Estimates only — measure on a 500-speech pilot first (token counting endpoint), compare
Opus vs Haiku quality against the human-labelled sample, then decide. Incremental runs only
process new speeches (same pattern as `metrics`), so ongoing cost is small.
Integration: raw HTTP from Rust via `ureq` (there is no official Rust SDK), API key from the
environment, results cached in SQLite keyed by speech id + prompt version.

## 4. Milestones
1. ed8 dictionary emotions + website page (free, no API key).
2. Topic coding of agenda items (LLM, ~$3) → topic × emotion analysis.
3. Pilot: 500 speeches claim extraction + emotion LLM classification; human-label 200 items;
   report agreement; decide model.
4. Fact density on the website.
5. Tier A matching + review queue; Tier B for statistics with review; publish reviewed claims.

## 5. Decisions needed
- Is publishing **any** per-claim verdicts about named MPs wanted (requires your review time and
  a correction/contact process), or only fact density + emotion?
- LLM budget and model (Opus 5.5 default vs Haiku 5.5 after the pilot); an Anthropic API key.
- Google Fact Check Tools API key (free) for Tier A.

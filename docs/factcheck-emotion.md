# Plan: fact-checking and emotional argumentation

Status (2026-11-29): **§1a implemented** (ed8 dictionary baseline, `src/emotion.rs`, table
`metrics_emotion`, on the website under Kennzahl → "Emotionen"). Everything else is still a plan;
decisions needed are listed at the end.

### 1b/1c status (2026-11-30)
- LLM provider: OpenRouter (`src/llm.rs`, `src/llmjobs.rs`); published model in `data/llm_model.txt`
  (now `google/gemini-2.5-flash`; free default `nvidia/nemotron-3-ultra-550b-a55b:free`).
- Topics: all 21,318 agenda titles (XML WP 18–21 + text protocols WP 1–17) → CAP major topic.
  Gemini vs Nemotron: 90 % agreement, κ 0.90. Manual review of 150 Nemotron labels: ≈ 97 % right
  after prompt v2. Cost (measured): ≈ $7 for all titles, ≈ $0.02/month for new ones.
- Emotion validation sample: 2,016 sentences (one per speech, WP 18–21 × party strata), labelled by
  Gemini. Share of sentences with negative emotion — LLM vs dictionary: AfD 57 % vs 21 %, Linke 51 %
  vs 24 %, Grüne 42 % vs 18 %, FDP 36 % vs 21 %, Union 29 % vs 17 %, SPD 23 % vs 17 %. The dictionary
  compresses party differences and disagrees with the LLM on the order of AfD/Linke; agreement is
  weak (κ 0.25 for "any negative"). Manual review of 45 Gemini labels: ≈ 85–90 % acceptable; it
  counts criticism generously as anger and policy aims as hope/enthusiasm → trust rankings more
  than absolute shares.
- Full LLM labelling of every sentence (WP 18–21 ≈ 2.9 M) not done: see `btvocab llm cost`.
- Website: page #/emotionen (topic-adjusted ed8 rates, topic × party heatmap, validation table);
  a WP appears once ≥ 50 % of its speeches have a topic.

### 1a results (MPs only, WP 14–21)
- Positive emotion words track **government participation**: CDU/CSU 17.0/17.5 (opposition WP 14/15)
  → 21.5 (WP 16, governing); FDP 18.6 → 22.4 (WP 17); Grüne 20.4 → 23.8 → 20.9 (WP 19/20/21).
- Negative emotion words are highest at the **outsider poles**: PDS/Linke in every WP (WP 21: 19.8
  per 1,000 vs AfD 15.7, Grüne 13.8, SPD 11.3, Union 10.9); BSW 18.6 in WP 20.
- Deviation from plain ed8: parliamentary courtesy terms (liebe, dank, danke, herzlichen, geehrte,
  verehrte, …; `config/ed8_exclude.txt`) are excluded — before that, the four most frequent
  "positive" hits in WP 21 were salutations/thanks.
- Known noise: topic words carry emotion labels (sicherheit → hope, krieg/gewalt → fear/anger,
  armut → sadness), so party differences partly reflect topics → §1c (topic × emotion) is the fix;
  LLM validation (§1b) still open.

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

> **Detailed implementation plan, measured pilot (real token counts and costs) and the government vs
> opposition pooled comparison: [factcheck-plan.md](factcheck-plan.md).** The estimates in §3 below are
> the older desk estimates.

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

## 3. Budget estimates

### Corpus size (measured 2026-11-29)
| Scope | Speeches | Words (speech text) | ≈ LLM input tokens |
|---|---|---|---|
| WP 18–21 (2013–today, XML) | 86k | 46.6M | ≈ 65M |
| WP 1–17 (1949–2013, text archives) | ≈ 0.6–0.8M (est.) | ≈ 150–180M (est.: 239M archive words × 63–75 % speech share) | ≈ 210–250M |
| Ongoing (WP 20 rate) | ≈ 650 / month | ≈ 0.32M / month | ≈ 0.45M / month |

Assumptions: ≈ 1.4 tokens per German word (verify with the token-counting endpoint in the pilot);
+20 % input overhead for instructions (mostly cacheable); output ≈ 15 % of input for emotion labels,
≈ 20 % for claim extraction (structured JSON). Prices: current Claude rates, Message Batches API
(50 % off, results within 24 h): **Claude Opus 5.5 $2 / $10** per 1M input/output tokens in batch
(default model), **Claude Haiku 5.5 $0.05 / $0.25** in batch. All figures are **estimates ± 50 %**
until the pilot has measured real token counts and output lengths.

### LLM API costs (batch)
| Job | Scope | Opus 5.5 | Haiku 5.5 |
|---|---|---|---|
| Pilot: 500 speeches, emotion + claims, real-time | — | ≈ $5 | < $0.20 |
| Topic coding of agenda titles (≈ 10k / ≈ 40k titles) | WP 18–21 / WP 1–17 | ≈ $11 / ≈ $45 | < $0.50 / ≈ $1 |
| Emotion classification (sentence level) | WP 18–21 | ≈ $260 | ≈ $7 |
| Emotion classification | WP 1–17 | ≈ $900 | ≈ $23 |
| Claim extraction (checkable claims, fact density) | WP 18–21 | ≈ $290 | ≈ $7 |
| Claim extraction | WP 1–17 | ≈ $1,000 | ≈ $25 |
| Tier B: map ≈ 20k statistical claims to official series | WP 18–21 | ≈ $140 | ≈ $4 |
| Tier A: match fact-checks to speeches (few thousand candidates) | all | ≈ $10 | < $1 |
| **Ongoing per month** (new speeches: emotion + claims + mapping) | — | **≈ $4–6** | **≈ $0.15** |

Scenario totals (one-off backfill + first year of updates):
- **Minimal** (ed8 dictionary only, no LLM): **$0**.
- **WP 18–21 with Haiku 5.5** (topic coding, emotion, claims, Tier A/B mapping): **≈ $20 + ≈ $2/year**.
- **WP 18–21 with Opus 5.5**: **≈ $710 + ≈ $60/year**.
- **Full 1949–today with Haiku 5.5**: **≈ $70 + ≈ $2/year**; with Opus 5.5: **≈ $2,650 + ≈ $60/year**.
- Mixed (recommended to evaluate in the pilot): Opus 5.5 for the small, judgment-heavy jobs
  (topic coding, Tier A/B mapping: ≈ $200), the cheaper model for bulk labelling if the pilot shows
  equal quality (≈ $15–50) — decision based on agreement with the human-labelled sample.

Other API costs: Google Fact Check Tools API — free with an API key; official statistics APIs
(Destatis GENESIS, BA, Eurostat) — free (GENESIS needs a free account for larger queries). Web
search inside LLM calls (Tier C triage only) is billed per search on top of tokens — avoid or cap it.

### Human time (the real cost of fact-checking)
| Task | Volume | Effort |
|---|---|---|
| Label emotion validation sample | 200 sentences | ≈ 3–4 h |
| Review Tier A matches | ≈ 100–300 | ≈ 5–10 h |
| Review Tier B statistical verdicts — all | ≈ 20k claims × 2 min | ≈ 650 h (not realistic) |
| Review Tier B — quality sample only | 1,000 claims | ≈ 35 h → publish aggregate accuracy, show only reviewed claims individually |
| Correction requests after publishing | ongoing | budget a few hours / month |

### Compute / hosting
Everything except LLM calls runs locally in minutes (parsing, dictionaries, aggregation); the
website stays static on the ZimaBoard — no added hosting cost.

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

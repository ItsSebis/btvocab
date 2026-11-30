# Decision models: fast, cheap LLMs for btvocab (research note, 2026-11-30)

Goal: models that answer directly (no or optional reasoning), are cheap and fast, and hold up on German short-text classification, claim extraction and verdict judgement.

**Provenance legend**
- **[V]** verified: fetched from `https://openrouter.ai/api/v1/models` and `/api/v1/models/<id>/endpoints` on 2026-11-30 (no key, no project data sent).
- **[M]** from memory or inference, not verified. Many models below are newer than my reliable knowledge, so I have **no verified German benchmark numbers for any of them**. Quality columns are priors, not evidence. Section 5 is the way to get evidence.
- OpenRouter publishes no throughput or latency numbers in the public API: `latency_last_30m` and `throughput_last_30m` are null for every endpoint I queried **[V]**. Speed is therefore unknown and has to be measured.

## 1. Shortlist

Prices are USD per 1M tokens, input/output, from the list endpoint **[V]**. The list price is a headline tier. Several models have multiple provider endpoints and tiers (flex, priority, batch) at 0.5x to 4.5x of it, for example gpt-6-luna endpoints range 0.05/0.25 to 0.2/1.0 and gemini-3.1-flash-lite 0.125/0.75 to 0.45/2.7. Pin a provider or check the tier before budgeting.

"Reasoning" = the model advertises the `reasoning` / `reasoning_effort` parameter **[V]**. Whether it can be fully turned off (`reasoning: {enabled:false}` or effort "none") must be tested per model **[M]**. Reasoning tokens are billed as output, which is where our 6x came from. "Struct." = `structured_outputs` in supported_parameters **[V]**; "S" means JSON schema supported, "J" means JSON mode only.

| # | OpenRouter id | $ in/out | Ctx | Reasoning | Struct. | Licence | German prior [M] |
|---|---|---|---|---|---|---|---|
| 1 | `anthropic/claude-haiku-5.5` | 0.10 / 0.50 (batch 0.05/0.25) | 1M | yes (adjustable) | S | closed | Strong. Claude has good German and our Haiku CLI path already works. |
| 2 | `openai/gpt-6-luna` | 0.10 / 0.50 (flex 0.05/0.25; batch 0.05/0.25) | 1.05M | yes (effort) | S | closed | Strong. Description says built for "classification", high-volume, latency-sensitive **[V]**. |
| 3 | `google/gemini-3.1-flash-lite` | 0.25 / 1.50 (cheaper tiers 0.125/0.75) | 1M | yes | S | closed | Strong. Same family as our current Flash. At list price it is about 2x the output price of Haiku 5.5. |
| 4 | `deepseek/deepseek-v4-flash-0731` | 0.046 / 0.27 (cheapest providers ~0.05/0.14) | 1M | yes | S | open weights, MoE 284B/13B active; DeepSeek licence MIT-style **[M]** | Good, but behind Western models in German. Provider quality varies (fp4/fp8). |
| 5 | `z-ai/glm-5.3-flash` | 0.036 / 0.081 (batch 0.023/0.068) | 1M | yes | S | likely open weights **[M]** | Unknown. Cheapest strong-looking option. Must be benchmarked. |
| 6 | `qwen/qwen3.8-flash` | 0.15 / 0.47 | 1M | yes | S | closed API (Alibaba) **[M]** | Qwen is good at German but not best-in-class. |
| 7 | `mistralai/mistral-small-2603` (Mistral Small 4) | 0.15 / 0.60 (batch 0.075/0.30) | 262k | yes (optional) | S | open weights, Apache-2.0 **[M]** | Good for a small model; European vendor with strong German/French focus. |
| 8 | `google/gemma-4-31b-it` | 0.10-0.20 / 0.34-0.40 | 262k | yes (optional thinking) | S | open weights, Gemma terms/Apache **[M, check]** | Gemma 3 was very good in multilingual use. Gemma 4 is likely at least as good. Self-hostable. |
| 9 | `openai/gpt-oss-120b` | 0.03-0.05 / 0.15-0.25 | 131k | yes (low/med/high, **cannot be fully off** **[M]**) | S | Apache-2.0 (open) | Mediocre in German. Always emits some reasoning, so output cost is uncertain. |
| 10 | `nvidia/nemotron-3.5-lightning` | 0.02-0.07 / 0.10-0.20 | 1M | yes | S | open weights (NVIDIA open model licence **[M]**) | Unknown. 3B active params, so likely weak at German nuance. Cheap and fast. |

Honorable mentions **[V]** (price and id only): `mistralai/ministral-8b-2512` (0.15/0.15, no reasoning, S), `qwen/qwen3-30b-a3b-instruct-2507` (0.1/0.3, non-thinking only, S, Apache-2.0 **[M]**), `google/gemma-3-27b-it` (0.08/0.16, no reasoning, S), `meta/muse-ember` (0.1/0.5), `upstage/solar-mini-4-5` (0.01/0.04, 3B active **[V]**, German unknown), `inclusionai/ling-3.0-flash` (0.021/0.063). `google/gemini-2.5-flash-lite` (0.1/0.4) is the old-generation fallback.

Non-reasoning models (no hidden tokens by construction, so best latency and cost predictability) **[V]**: mistral-small-3.2-24b (0.075/0.2), ministral-8b/14b, qwen3-30b-a3b-instruct-2507, gemma-3-27b, llama-4-scout/maverick, gpt-4.1-nano/mini. These are older generations, so quality is capped, but they never think.

## 2. Small specialised options for classification

| Approach | Beats a general LLM when | Does not when |
|---|---|---|
| Embeddings (multilingual-e5, bge-m3, or an API embedding) + logistic regression or kNN | A fixed label set with at least ~50-200 labelled examples per class. Agenda title to topic is the best fit. Cost is near zero, runs locally on CPU, deterministic, and can be re-run for free on any new Wahlperiode. | Labels are subtle, depend on context, or change often. |
| Fine-tuned German or multilingual encoder (gbert-base/large, xlm-roberta, ModernGBERT) | A stable task with 2-10k labels. The emotion task qualifies: 2,016 labelled sentences are enough to try. 10-50 ms per item on one GPU and negligible cost, ideal for the full ~2.6 M sentences. | Labels come from an LLM, so you inherit its noise. Then you only distill it, which is still useful for cost. |
| Zero-shot NLI classifier (e.g. mDeBERTa-xnli) | Prototype without labels. | Usually worse than a small LLM. |
| Fine-tuned small decoder (Qwen/Gemma 4-9B class, LoRA) | You need structured output and the extraction style is fixed. Distilling Gemini/Haiku claim extractions into it removes API cost. | Only ~14 pilot speeches exist, so there is not enough data yet. |

Practical pattern: use an LLM to label a sample, then train an embedding or encoder classifier on it, and use the LLM only for low-confidence cases (cascade). This fits tasks (b) well. It does not fit (a) or (c), which need generation and judgement.

## 3. Recommendation per task

Scale **[assumption, from task brief]**: 46.7 M words x 1.6 = ~75 M input tokens; claim-extraction output = 0.76 x 46.7 M = ~35.5 M tokens. Costs are tokens only, at the list prices above, with reasoning off. A prompt overhead of a few hundred tokens per call adds more if you send one speech per call, so cache the system prompt (cache-read price is ~10% of input **[V]**).

### (a) Claim extraction (long input, long structured output)
Cost for the full WP 18-21 (75 M in / 35.5 M out):

| Model | Cost |
|---|---|
| gemini-2.5-flash (baseline, reasoning off) | ~$111 |
| gemini-3.1-flash-lite (list) | ~$72 (~$36 at the cheapest tier) |
| mistral-small-2603 | ~$32 |
| gemma-4-31b | ~$20-29 |
| claude-haiku-5.5 | ~$25 (~$13 batch) |
| gpt-6-luna | ~$25 (~$13 flex/batch) |
| deepseek-v4-flash-0731 | ~$13 |
| glm-5.3-flash | ~$6 |

Recommendation: benchmark **claude-haiku-5.5** and **gpt-6-luna** as the quality-first choices (about 4x cheaper than the baseline), and **glm-5.3-flash** or **deepseek-v4-flash-0731** as the cost-first choice (about 10-20x cheaper). Output dominates cost (the output price matters about 2-3x more than the input price), so keep the JSON compact (short keys, no echoing of the quote text when offsets suffice). Extraction is the task where small models lose most (recall and faithfulness of quotes), so do not go below the ~30B-class here without evidence.

### (b) Short-text classification (agenda title to topic, sentence to emotion)
Inputs are tiny and outputs are a label, so cost is negligible if you batch many items per call (20-50 titles or sentences per request) and use a schema with an enum. Emotion sentences, if all ~2.6 M were classified in batches: ~75 M in, ~10-25 M out, about $3-10 on glm-5.3-flash, deepseek-v4-flash, nemotron-3.5-lightning or gpt-oss-120b, and about $15-30 on Haiku 5.5 or Luna.
- Agenda titles: embeddings + classifier (section 2), with an LLM (Luna or Haiku 5.5) labelling the training set and handling the low-confidence tail.
- Emotions: fine-tuned German encoder distilled from LLM labels, or a cheap LLM (glm-5.3-flash, deepseek-v4-flash, ministral-8b, qwen3-30b-a3b-instruct) with the 2,016 labelled sentences as the benchmark. Prefer a non-reasoning model here, since thinking adds no value for single-label tasks.

### (c) Verdict suggestion plus confidence (evidence in, short JSON out)
Volume is small: even at 100 k claims x ~1.5 k input tokens and ~150 output tokens (150 M in / 15 M out, **[assumption]**) it is $10-40 on every candidate. This is the one task where a bit of reasoning can be worth paying for, so quality matters more than price. Use **claude-haiku-5.5** or **gpt-6-luna** (with low reasoning effort as an option), and keep Gemini 2.5 Flash as the comparison. Verdict calibration (the confidence field) is where small models are overconfident, so check the confusion matrix.

## 4. Caveats
- The list shows many 2026 models whose quality I cannot judge from memory. "Flash"-class Chinese models typically score well on English and Chinese benchmarks but German nuance is the usual gap.
- Open-weight models on OpenRouter run on third-party providers with fp4/nvfp4/int4 quantisation **[V]**, which can degrade JSON reliability and German quality. Pin a provider (`provider.order`, `allow_fallbacks:false`) in the benchmark and in production.
- `reasoning` support in the list does not mean "off is allowed". Test `reasoning:{enabled:false}` (or effort none) and look at `usage.completion_tokens_details.reasoning_tokens` to confirm zero hidden tokens.
- Check data policies on the OpenRouter provider page for any provider you use. The input is public Bundestag text, so privacy is low-risk.

## 5. Suggested benchmark

Candidates (3 plus baseline): **claude-haiku-5.5**, **gpt-6-luna**, **glm-5.3-flash** (or deepseek-v4-flash-0731 as the alternative cheap model). Optional 4th: mistral-small-2603 (best German-vendor open model). Baseline: stored gemini-2.5-flash results.

| Task | Data | Method | Metric |
|---|---|---|---|
| (a) extraction | 14 pilot speeches with stored extractions | Same prompt and schema, reasoning off, temperature 0. Treat Gemini output as a **reference, not truth**, and hand-check about 3 speeches. | JSON validity rate; claim count ratio; claim-level recall/precision vs Gemini via fuzzy match (embedding similarity > ~0.85 or quote-offset overlap); share of claims whose quote is a verbatim substring of the speech (faithfulness); tokens in/out and reasoning tokens; wall-clock per speech; $ per 1,000 speeches. |
| (b) emotion | 2,016 labelled sentences (split off 20% if you want a fine-tune baseline) | Batch of 25 per call, enum schema | Accuracy and macro-F1 vs labels, per-class F1, parse failures, $/1,000 sentences. Add an embedding+LR and gbert fine-tune baseline for comparison. |
| (b) topic | Agenda titles with existing labels, if any | Same | Accuracy, plus agreement with the embedding classifier. |
| (c) verdict | 30-50 claims from the pilot with stored evidence, hand-labelled by you | Compare against the Gemini verdict and your label | Accuracy on 4 classes, confusion matrix (in particular "widerlegt" vs "ungenau"), calibration of confidence (mean confidence on correct vs wrong). |

Run each candidate 2x on 3 speeches to measure run-to-run variance. Decision rule: adopt a cheaper model if JSON validity is at least 99%, claim recall is within ~5 points of Gemini, and quote faithfulness is not worse. Time per call can only be measured here, since OpenRouter publishes no throughput **[V]**.

Raw model list snapshot: 472 models, queried 2026-11-30.

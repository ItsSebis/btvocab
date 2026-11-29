# Why does the AfD score so high on lexical diversity (MTLD)?

Analysis 2026-11-29 on official XML speeches, WP 19–21, MPs only (no government speeches), no
leaked chair text. Scripts were ad-hoc (Python over `data/btvocab.sqlite`); numbers below are
reproducible with the queries described.

## Short answer

The AfD's high MTLD is **real and robust**, but it measures a **register**, not "a richer vocabulary"
in an educational sense: a confrontational outsider-opposition style that uses fewer function words,
far fewer "wir"-constructions, more evaluative coinages and rhetorical devices. **DIE LINKE shows
almost the same profile** (+1.8 MTLD apart on the same agenda items), so it is not a far-right
peculiarity but a style shared by both parties at the poles that have never governed federally.
MTLD rewards variation of any kind, including invented pejorative compounds.

## What it is *not*

| Explanation | Test | Result |
|---|---|---|
| Speech length (MTLD is mildly length-dependent) | MTLD by length bin | AfD/Linke lead in **every** bin ≥ 200 tokens (e.g. 400–600: AfD 122.2, Linke 118.5, FDP 110.3, CDU/CSU 107.3, Grüne 107.8, SPD 105.5); only very short speeches (< 200 tokens: questions, interventions) show no gap |
| Topic mix (AfD speaks on different topics) | Paired difference within the same agenda item (≈ 4,500 shared items) | AfD − CDU/CSU **+15.4 ± 0.8**, − SPD +17.0, − Grüne +14.2, − FDP +12.2, − Linke +1.8 ± 1.0 |
| A few outlier speakers | Distribution of speaker means (≥ 10 speeches) | 64 % of AfD speakers above 115 (Linke 55 %, FDP 30 %, CDU/CSU 30 %, Grüne 26 %, SPD 21 %); median AfD speaker 122.1 vs 104–109 for SPD/Union/Grüne/FDP |
| Government role (ministers' speeches) | MPs-only population | Unchanged (government speeches already excluded here) |
| Less repetition of the bill's technical terms | Share of the speech's top-5 content words; reuse of agenda-title word stems | **No difference** (top-5: 8.2–8.6 % for all; title stems 5.3–5.8 % for all) — hypothesis falsified |

## What drives it (speeches of 400–900 tokens, 1,500 random per party)

| Feature | AfD | Linke | CDU/CSU | SPD | Grüne | FDP |
|---|---|---|---|---|---|---|
| Function-word share % | **49.5** | 50.6 | 51.8 | 52.0 | 52.0 | 51.6 |
| "wir/uns/unser*" per 1,000 words | **17.3** | 15.5 | 29.1 | 30.9 | 25.6 | 27.0 |
| "Sie/Ihnen/Ihr*" (direct address) per 1,000 | **16.8** | 14.4 | 12.5 | 9.6 | 14.5 | 12.4 |
| Rare words (pooled freq ≤ 3) % | **3.35** | 2.61 | 2.31 | 2.25 | 2.26 | 2.23 |
| "!" per 1,000 words | **6.8** | 6.4 | 4.9 | 5.2 | 5.8 | 5.1 |
| "?" per 1,000 words | **3.7** | 3.2 | 2.2 | 1.9 | 2.6 | 2.3 |
| Scare quotes „…“ per 1,000 | **3.1** | 2.1 | 2.1 | 1.8 | 2.0 | 1.8 |
| Courtesy formulas per 1,000 | 5.6 | 6.0 | 6.2 | 6.5 | 6.0 | 7.0 |
| Long words (≥ 15 letters) % | 3.6 | 3.6 | 3.6 | 3.4 | 3.5 | 3.5 |

1. **Fewer function words and far fewer "wir"-constructions.** Parties in or close to government
   narrate their own action ("Wir haben … wir werden … unsere Koalition"), which repeats the same
   pronouns and auxiliaries — exactly what lowers type–token-based measures. AfD and Linke speak
   *about* and *to* others ("Sie", "die Regierung", "die Bürger").
2. **More rare words — mostly evaluative coinages.** Random AfD hapaxes: *Windradmonster,
   Offshoreschnitzel, falschgrüne, herbeifabuliertes, wahrheitsministerialen, dreisterweise,
   obrigkeitshörigen, Ersatzmigration*. Linke: *Reichenghettos, Golfdiktatur, Marktgläubigkeit,
   Sparlogik, Konzernsubventionen*. SPD rare words are mostly technical compounds from legislation
   (*Immobilienwertermittlungsverordnung, Trassenentgeltanstiegs*). Ad-hoc compounding is productive
   in German, so polemic word-creation directly raises the type count.
3. **Rhetorical register**: more questions, exclamations and scare quotes — a confrontational,
   performative style that draws vocabulary from many domains instead of the policy detail.
4. **Opposition status alone explains only a little**: Grüne and FDP were in opposition in WP 19 and
   scored higher then than in government in WP 20 (≈ +4), far less than the AfD/Linke gap (≈ +15).
   The decisive factor looks like *constructive* (engaging with the bill's detail, coalition-ready)
   vs. *fundamental* opposition register.

## Historical check (added after WP 14–17 were parsed from the text archives)

MPs only, speaker-level MTLD means: the PDS / DIE LINKE was the **top party in every Wahlperiode
since 1998 in which it had a parliamentary group** — WP 14: PDS 121.1 vs 111–112.5 for all others;
WP 16: DIE LINKE 117.1 vs 110–114; WP 17: 112.0 (narrowly ahead of FDP 111.5); WP 18: 114.6 vs
108–110 (WP 15: only 2 PDS MPs, below the 5-speaker threshold). The AfD joined at the top from WP 19.
So the high-MTLD profile belongs to the **outsider/fundamental-opposition role across 25 years**,
not to one party or ideology. No break between text-era WP 17 and XML-era WP 18 values, consistent
with the text-vs-XML validation (word ratio 1.000).

## Back to 1949 (added after WP 1–13 were parsed, spelling/OCR-normalised)

MPs only, speaker-level MTLD means. The outsider pattern holds **since reunification**:
WP 12 (1990–94) PDS/Linke Liste 127.2 and Bündnis 90/Die Grünen (east German Gruppe) 125.1 vs
110.6–111.4 for all others; WP 13 PDS 121.0 vs 110–114; WP 11 (PDS only from Oct 1990) the east
German Bündnis 90/Grüne led with 115.7. **It does not hold for the early Federal Republic**: in WP 1
(1949–53) the KPD had the *lowest* MTLD (93.3; Union 99.8, SPD 100.5, DRP 106.8). Overall MTLD
rose from ≈ 97–103 (WP 1–5) to ≈ 105–111 (WP 8 onward) for all parties alike — partly language
change, partly the protocols' editing and the scan/OCR quality of old volumes, so compare parties
*within* a Wahlperiode, not absolute values across eras.

## Implications for the website and for interpretation

**Implemented 2026-11-29:** MTLD is labelled "Abwechslung im Wortgebrauch" on the site, the
metrics page has the explainer "Warum liegen AfD und Linke bei der Abwechslung vorn?", and the
style metrics `pct_function`, `wir_rate`, `sie_rate`, `pct_rare`, `question_rate`, `exclaim_rate`
(src/style.rs) are computed for every speech and shown per party × WP with CIs. They reproduce the
pattern across WP 14–21: "wir" rises when a party governs (Union 14.0 → 21.6 entering the grand
coalition in WP 16; Grüne 20.7 → 28.9 → 19.7 for WP 19/20/21), "Sie" rises in opposition (Union WP 14/15:
18.1/16.7; Grüne WP 21: 23.1), and the PDS (WP 14) and AfD (WP 19–21) have the most rare words.

- Present MTLD as **"Abwechslung im Wortgebrauch"**, not as vocabulary *quality*; explicitly note
  that polemic coinages and fewer "wir"-sentences raise it.
- Add a short explainer on the metrics page linking to these findings (proposed section
  "Warum liegen AfD und Linke vorn?"), with the within-agenda-item comparison as the fair view.
- Candidate new metrics making the mechanism visible: function-word share, "wir" vs "Sie" rate,
  rare-word share, rhetorical-question rate — cheap (no LLM) and complementary to the emotion plan.
- Open question (not testable with current data): share of read-out prepared text vs free speech.

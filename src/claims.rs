//! Fact-check pilot: LLM extraction of checkable factual claims from whole speeches, with exact
//! token / cost measurement and extrapolation to the corpus (docs/factcheck-plan.md).
//!
//! The pilot is deliberately tiny (a fixed, stratified set of ~14 speeches): it tests the
//! extraction prompt and measures prompt / completion / reasoning tokens, seconds and the exact
//! charge per request. `estimate` then fits tokens = a + b·words per speech (least squares) and
//! applies the fit to the real word counts of each corpus scope.
//!
//! Results: table `claim_pilot` (one row per speech × model × prompt version) and
//! `<data-dir>/claims_pilot.json` (claims, measurements, fits, estimates), which `export` copies
//! to the website as `factcheck_pilot.json`.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::analyze::{SummaryOptions, population_where};
use crate::llm::{Client, extract_json};

pub const PROMPT_VERSION: i64 = 1;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS claim_pilot (
    speech_id         TEXT NOT NULL,
    model             TEXT NOT NULL,
    prompt_version    INTEGER NOT NULL,
    reasoning         TEXT NOT NULL,     -- reasoning effort sent ('none' = parameter omitted)
    words             INTEGER NOT NULL,  -- word tokens of the speech (metrics.n_tokens)
    prompt_tokens     INTEGER NOT NULL,
    completion_tokens INTEGER NOT NULL,  -- incl. reasoning tokens
    reasoning_tokens  INTEGER NOT NULL,
    cost              REAL,              -- exact $ reported by OpenRouter
    seconds           REAL NOT NULL,
    reply             TEXT NOT NULL,     -- parsed JSON {"claims": [...]}
    created_at        TEXT NOT NULL,
    PRIMARY KEY (speech_id, model, prompt_version, reasoning)
) WITHOUT ROWID;
"#;

/// Pilot strata: (Wahlperiode, party, speeches). Modern parties ×2, FDP from WP 20 (not in WP 21),
/// two historical text-archive speeches to see whether old (OCR) text tokenises differently.
const STRATA: &[(u16, &str, usize)] = &[
    (21, "AfD", 2),
    (21, "CDU/CSU", 2),
    (21, "SPD", 2),
    (21, "BÜNDNIS 90/DIE GRÜNEN", 2),
    (21, "DIE LINKE", 2),
    (20, "FDP", 2),
    (17, "SPD", 1),
    (11, "CDU/CSU", 1),
];

const SYSTEM: &str = r#"You extract CHECKABLE FACTUAL CLAIMS from a German Bundestag speech.

A checkable factual claim asserts something about the past or present that could be verified against a record: a number or statistic, a historical event, what a law, court ruling or official document says, what a named person or institution said or did, or a factual comparison.
NOT claims (skip them): opinions and evaluations ("katastrophal", "gescheitert"), demands ("wir müssen"), predictions, promises, intentions, rhetorical questions, procedural remarks, praise or thanks, the speaker's own plans.

Return JSON only, no prose:
{"claims":[{"q":"<verbatim quote from the speech, max 30 words>","c":"<the claim as one neutral, self-contained German sentence: who/what, when, where>","t":"statistik|historisch|rechtlich|zitat|ereignis|vergleich","num":<true if it contains a number or amount>,"src":"<most specific official source to check it, e.g. 'Destatis Verbraucherpreisindex', 'BA Arbeitslosenstatistik', 'Bundeshaushalt 2025 Einzelplan 14', 'BGBl.', 'BVerfG-Urteil'; '' if unclear>"}]}

Rules: copy quotes exactly (same words, same spelling); one entry per distinct claim; at most 25 claims, the most specific ones first; if there are none return {"claims":[]}."#;

#[derive(Debug, Clone)]
pub struct PilotSpeech {
    pub id: String,
    pub wahlperiode: u16,
    pub party: String,
    pub speaker: String,
    pub date: String,
    pub session: i64,
    pub top_title: String,
    pub words: i64,
    pub text: String,
}

fn population() -> String {
    population_where(&SummaryOptions {
        wahlperioden: vec![],
        min_tokens: 50,
        exclude_government: false,
        min_speakers: 0,
        bootstrap_iters: 0,
    })
}

/// The fixed pilot sample: per stratum, MPs' speeches of 300–1500 words (typical debate
/// speeches), picked deterministically by hash of the speech id.
pub fn sample(conn: &Connection) -> Result<Vec<PilotSpeech>> {
    let sql = format!(
        "SELECT s.id, s.wahlperiode, s.party, COALESCE(s.speaker_name, ''), s.date,
                COALESCE(s.top_title, ''), m.n_tokens, s.text, s.session
         FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {} AND s.role_kind IS NULL AND s.wahlperiode = ?1 AND s.party = ?2
           AND m.n_tokens BETWEEN 300 AND 1500",
        population()
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut out = Vec::new();
    for &(wp, party, k) in STRATA {
        let mut rows: Vec<PilotSpeech> = stmt
            .query_map(params![wp, party], |r| {
                Ok(PilotSpeech {
                    id: r.get(0)?,
                    wahlperiode: r.get(1)?,
                    party: r.get(2)?,
                    speaker: r.get(3)?,
                    date: r.get(4)?,
                    top_title: r.get(5)?,
                    words: r.get(6)?,
                    text: r.get(7)?,
                    session: r.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        rows.sort_by_key(|s| crate::llmjobs::fnv(&format!("claims-pilot:{}", s.id)));
        out.extend(rows.into_iter().take(k));
    }
    Ok(out)
}

const BATCH_FORMAT: &str = r#"

INPUT FORMAT: several speeches, each starting with a line "=== <id>". Extract claims for each speech separately (quotes only from that speech). Return one entry per speech, also when it has no claims:
{"speeches":[{"id":"<id>","claims":[ ...claims as specified above... ]}]}"#;

const BATCH_SCHEMA: &str = r#"{"type":"object","properties":{"speeches":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"claims":{"type":"array","items":{"type":"object","properties":{"q":{"type":"string"},"c":{"type":"string"},"t":{"type":"string","enum":["statistik","historisch","rechtlich","zitat","ereignis","vergleich"]},"num":{"type":"boolean"},"src":{"type":"string"}},"required":["q","c","t","num","src"]}}},"required":["id","claims"]}}},"required":["speeches"]}"#;

/// Pilot via the Claude Code CLI (`claude -p`, subscription): `batch` speeches per call. Usage is
/// split over the speeches of a call by word share. Stored as model `claude-cli/<model>`,
/// variant `batch<N>` (column `reasoning`).
pub fn run_cli(conn: &Connection, data_dir: &Path, model: &str, batch: usize) -> Result<usize> {
    conn.execute_batch(SCHEMA)?;
    let (mname, variant) = (format!("claude-cli/{model}"), format!("batch{batch}"));
    let mut todo = Vec::new();
    for s in sample(conn)? {
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND prompt_version = ?3 AND reasoning = ?4",
                params![s.id, mname, PROMPT_VERSION, variant],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            todo.push(s);
        }
    }
    let system = format!("{SYSTEM}{BATCH_FORMAT}");
    let mut done = 0;
    for chunk in todo.chunks(batch.max(1)) {
        let user: String = chunk.iter().map(|s| format!("=== {}\n{}\n\n", s.id, user_prompt(s))).collect();
        let r = crate::claudecli::run(
            data_dir,
            &crate::claudecli::CliCall { model, system: &system, user: &user, schema: BATCH_SCHEMA, tools: "", timeout: std::time::Duration::from_secs(1200) },
        )?;
        let words: f64 = chunk.iter().map(|s| s.words as f64).sum();
        let empty = vec![];
        let got = r.value["speeches"].as_array().unwrap_or(&empty);
        eprintln!(
            "  claude -p {model}: {} speeches, {:.0} words → {} in / {} out tokens, {:.1} s, {} turns, ≈ ${:.4} list-price equivalent",
            chunk.len(), words, r.input_tokens, r.output_tokens, r.seconds, r.turns, r.cost_equiv
        );
        for s in chunk {
            let Some(e) = got.iter().find(|e| e["id"] == s.id.as_str()) else {
                eprintln!("    {}: missing from the reply — retried on the next run", s.id);
                continue;
            };
            let share = s.words as f64 / words;
            let reply = serde_json::json!({"claims": e["claims"].clone()});
            conn.execute(
                "INSERT INTO claim_pilot VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10, ?11)",
                params![
                    s.id, mname, PROMPT_VERSION, variant, s.words, (r.input_tokens as f64 * share).round() as i64,
                    (r.output_tokens as f64 * share).round() as i64, r.cost_equiv * share, r.seconds * share,
                    reply.to_string(), crate::fetch::now_iso()
                ],
            )?;
            done += 1;
        }
    }
    Ok(done)
}

const VERIFY_SYSTEM: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches against official primary sources (Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, bundeshaushalt.de, gesetze-im-internet.de, bundesverfassungsgericht.de, official government press releases). Use web search; prefer the primary source over news articles.

Judge against the data that was available on the date of the speech (official figures get revised later). Tolerance: the precision the speaker used ("rund", "über", rounding). If you cannot find a reliable source quickly, answer "nicht prüfbar" — never guess. Cite only pages that you actually found in your search results.

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the source says, with reference period>","source_title":"<source>","source_url":"<url>","note":"<one or two neutral German sentences explaining the verdict>"}]}"#;

const VERIFY_SCHEMA: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"value":{"type":"string"},"source_title":{"type":"string"},"source_url":{"type":"string"},"note":{"type":"string"}},"required":["id","verdict","value","source_title","source_url","note"]}}},"required":["results"]}"#;

/// Tier C test: let `claude -p` (with WebSearch/WebFetch) draft verdict suggestions for the first
/// `n` numeric claims of the reference run (`ref_model`/`ref_variant`), all in one call.
/// Suggestions are stored in `claim_suggest` and shown in the review queue — never as verdicts.
pub fn verify_cli(conn: &Connection, data_dir: &Path, model: &str, ref_model: &str, ref_variant: &str, n: usize) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS claim_suggest (
            claim_key TEXT NOT NULL, model TEXT NOT NULL, verdict TEXT NOT NULL, value TEXT, source_title TEXT,
            source_url TEXT, note TEXT, created_at TEXT NOT NULL, PRIMARY KEY (claim_key, model)) WITHOUT ROWID;",
    )?;
    let by_id: std::collections::HashMap<String, PilotSpeech> = sample(conn)?.into_iter().map(|s| (s.id.clone(), s)).collect();
    let mut st = conn.prepare("SELECT speech_id, reply FROM claim_pilot WHERE model = ?1 AND reasoning = ?2 AND prompt_version = ?3 ORDER BY speech_id")?;
    let rows: Vec<(String, String)> = st.query_map(params![ref_model, ref_variant, PROMPT_VERSION], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut items = Vec::new();
    for (sid, reply) in rows {
        let v: Value = serde_json::from_str(&reply)?;
        for (k, c) in v["claims"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
            if c["num"] == true && by_id.contains_key(&sid) {
                items.push((format!("{sid}#{k}"), sid.clone(), c));
            }
        }
    }
    items.sort_by_key(|(key, _, _)| crate::llmjobs::fnv(&format!("verify:{key}")));
    items.truncate(n);
    let user: String = items
        .iter()
        .map(|(key, sid, c)| {
            let s = &by_id[sid];
            format!("id: {key}\nRede: {} ({}), {}\nZitat: {}\nBehauptung: {}\n\n", s.speaker, s.party, s.date, c["q"].as_str().unwrap_or(""), c["c"].as_str().unwrap_or(""))
        })
        .collect();
    let r = crate::claudecli::run(
        data_dir,
        &crate::claudecli::CliCall { model, system: VERIFY_SYSTEM, user: &user, schema: VERIFY_SCHEMA, tools: "WebSearch,WebFetch", timeout: std::time::Duration::from_secs(1800) },
    )?;
    eprintln!(
        "claude -p {model} verify: {} claims → {} in / {} out tokens, {} web searches, {} turns, {:.0} s, ≈ ${:.4} list-price equivalent",
        items.len(), r.input_tokens, r.output_tokens, r.web_searches, r.turns, r.seconds, r.cost_equiv
    );
    let mname = format!("claude-cli/{model}");
    for res in r.value["results"].as_array().cloned().unwrap_or_default() {
        let key = res["id"].as_str().unwrap_or("");
        if let Some((_, _, c)) = items.iter().find(|(k, _, _)| k == key) {
            println!("- {}\n  {} | {} | {}\n  {}", c["c"].as_str().unwrap_or(""), res["verdict"], res["value"], res["source_url"], res["note"]);
            conn.execute(
                "INSERT OR REPLACE INTO claim_suggest VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![key, mname, res["verdict"].as_str(), res["value"].as_str(), res["source_title"].as_str(), res["source_url"].as_str(), res["note"].as_str(), crate::fetch::now_iso()],
            )?;
        }
    }
    Ok(())
}

fn user_prompt(s: &PilotSpeech) -> String {
    format!(
        "Rede im Deutschen Bundestag, {} ({}. Wahlperiode), {} ({}). Tagesordnungspunkt: {}\n\n{}",
        s.date, s.wahlperiode, s.speaker, s.party, if s.top_title.is_empty() { "—" } else { &s.top_title }, s.text
    )
}

/// Run the pilot for speeches not yet done with this model / reasoning setting.
pub fn run(conn: &Connection, client: &mut Client, model: &str, reasoning: &str, limit: Option<usize>) -> Result<usize> {
    conn.execute_batch(SCHEMA)?;
    let mut done = 0;
    for s in sample(conn)? {
        if limit.is_some_and(|l| done >= l) {
            break;
        }
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND prompt_version = ?3 AND reasoning = ?4",
                params![s.id, model, PROMPT_VERSION, reasoning],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            continue;
        }
        let r = client.chat(model, SYSTEM, &user_prompt(&s))?;
        let v = extract_json(&r.content).with_context(|| format!("speech {}", s.id))?;
        let n = v["claims"].as_array().map_or(0, Vec::len);
        eprintln!(
            "  {} WP {} {:<22} {:>5} words → {:>2} claims | {} in / {} out ({} reasoning) | {:.1} s | ${}",
            s.id, s.wahlperiode, s.party, s.words, n, r.prompt_tokens, r.completion_tokens, r.reasoning_tokens, r.seconds,
            r.cost.map_or("?".into(), |c| format!("{c:.5}"))
        );
        conn.execute(
            "INSERT INTO claim_pilot VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                s.id, model, PROMPT_VERSION, reasoning, s.words, r.prompt_tokens as i64, r.completion_tokens as i64,
                r.reasoning_tokens as i64, r.cost, r.seconds, v.to_string(), crate::fetch::now_iso()
            ],
        )?;
        done += 1;
    }
    Ok(done)
}

/// Ordinary least squares y = a + b·x.
pub fn ols(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len() as f64;
    if n < 2.0 {
        return (0.0, y.first().copied().unwrap_or(0.0) / x.first().copied().unwrap_or(1.0).max(1.0));
    }
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let sxx: f64 = x.iter().map(|v| (v - mx).powi(2)).sum();
    let sxy: f64 = x.iter().zip(y).map(|(a, b)| (a - mx) * (b - my)).sum();
    let b = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (my - b * mx, b)
}

/// Normalise for the verbatim check: lowercase, letters/digits only, single spaces.
fn norm(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { ' ' }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Scope {
    label: &'static str,
    speeches: f64,
    words: f64,
}

fn scopes(conn: &Connection) -> Result<Vec<Scope>> {
    let pop = population();
    let q = |cond: &str, arg: &str| -> Result<(f64, f64)> {
        Ok(conn.query_row(
            &format!("SELECT COUNT(*), COALESCE(SUM(m.n_tokens), 0) FROM speech s JOIN metrics m ON m.speech_id = s.id WHERE {pop} AND {cond}"),
            [arg],
            |r| Ok((r.get::<_, i64>(0)? as f64, r.get::<_, i64>(1)? as f64)),
        )?)
    };
    let last: String = conn.query_row("SELECT MAX(date) FROM speech", [], |r| r.get(0))?;
    let year_ago = format!("{}{}", last[..4].parse::<i32>().unwrap_or(2000) - 1, &last[4..]);
    let (m_n, m_w) = q("s.wahlperiode >= ?1", "18")?;
    let (o_n, o_w) = q("s.wahlperiode <= ?1", "17")?;
    let (y_n, y_w) = q("s.date > ?1", &year_ago)?;
    Ok(vec![
        Scope { label: "WP 18–21 (2013–heute)", speeches: m_n, words: m_w },
        Scope { label: "WP 1–17 (1949–2013)", speeches: o_n, words: o_w },
        Scope { label: "Gesamt 1949–heute", speeches: m_n + o_n, words: m_w + o_w },
        Scope { label: "Laufend pro Monat", speeches: y_n / 12.0, words: y_w / 12.0 },
    ])
}

/// Measurements, fits and corpus estimates for one model / reasoning setting; prints a summary and
/// returns the JSON written to `claims_pilot.json`.
pub fn estimate(conn: &Connection, model: &str, reasoning: &str, concurrency: f64) -> Result<Value> {
    conn.execute_batch(SCHEMA)?;
    let sample = sample(conn)?;
    let by_id: std::collections::HashMap<&str, &PilotSpeech> = sample.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut stmt = conn.prepare(
        "SELECT speech_id, words, prompt_tokens, completion_tokens, reasoning_tokens, cost, seconds, reply
         FROM claim_pilot WHERE model = ?1 AND prompt_version = ?2 AND reasoning = ?3",
    )?;
    let rows: Vec<(String, f64, f64, f64, f64, Option<f64>, f64, String)> = stmt
        .query_map(params![model, PROMPT_VERSION, reasoning], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, i64>(1)? as f64,
                r.get::<_, i64>(2)? as f64,
                r.get::<_, i64>(3)? as f64,
                r.get::<_, i64>(4)? as f64,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    anyhow::ensure!(!rows.is_empty(), "no pilot results for {model} (reasoning {reasoning}) — run `btvocab claims pilot` first");

    let words: Vec<f64> = rows.iter().map(|r| r.1).collect();
    let (pin_a, pin_b) = ols(&words, &rows.iter().map(|r| r.2).collect::<Vec<_>>());
    let (out_a, out_b) = ols(&words, &rows.iter().map(|r| r.3).collect::<Vec<_>>());
    let (sec_a, sec_b) = ols(&words, &rows.iter().map(|r| r.6).collect::<Vec<_>>());
    let sum = |f: &dyn Fn(&(String, f64, f64, f64, f64, Option<f64>, f64, String)) -> f64| rows.iter().map(f).sum::<f64>();
    let (tw, tin, tout, treason, tsec) = (sum(&|r| r.1), sum(&|r| r.2), sum(&|r| r.3), sum(&|r| r.4), sum(&|r| r.6));
    let tcost: Option<f64> = rows.iter().map(|r| r.5).sum();
    let price = crate::llmjobs::pricing(model).ok().flatten();
    // $ per token: list price, else the measured average.
    let (p_in, p_out) = price.unwrap_or((0.0, 0.0));

    let mut speeches = Vec::new();
    let (mut n_claims, mut n_verbatim, mut n_stat) = (0usize, 0usize, 0usize);
    let mut party_density: std::collections::BTreeMap<String, (f64, f64, usize)> = Default::default();
    // Pooled government vs opposition: all speeches of the governing parties on the speech date vs
    // all opposition speeches (claims / words summed over the bloc, not a mean of party values).
    let mut bloc_density: std::collections::BTreeMap<&'static str, (f64, f64, usize)> = Default::default();
    for (id, w, pi, po, pr, cost, sec, reply) in &rows {
        let Some(s) = by_id.get(id.as_str()) else { continue };
        let v: Value = serde_json::from_str(reply)?;
        let text = norm(&s.text);
        let claims: Vec<Value> = v["claims"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(k, mut c)| {
                if let Some(sg) = suggestion(conn, &format!("{id}#{k}")) {
                    c["suggest"] = sg;
                }
                let q = norm(c["q"].as_str().unwrap_or(""));
                let verbatim = !q.is_empty() && text.contains(&q);
                n_verbatim += usize::from(verbatim);
                n_stat += usize::from(c["t"] == "statistik" || c["num"] == true);
                c["verbatim"] = json!(verbatim);
                c
            })
            .collect();
        n_claims += claims.len();
        let e = party_density.entry(s.party.clone()).or_default();
        e.0 += claims.len() as f64;
        e.1 += w;
        e.2 += 1;
        let bloc = crate::interactions::bloc_on(&s.party, &s.date);
        if let Some(b) = bloc {
            let e = bloc_density.entry(b).or_default();
            e.0 += claims.len() as f64;
            e.1 += w;
            e.2 += 1;
        }
        speeches.push(json!({
            "bloc": bloc,
            "id": id, "wp": s.wahlperiode, "party": s.party, "speaker": s.speaker, "date": s.date, "session": s.session,
            "top": s.top_title, "words": w, "prompt_tokens": pi, "completion_tokens": po,
            "reasoning_tokens": pr, "cost": cost, "seconds": sec, "claims": claims,
        }));
    }
    let density = n_claims as f64 / tw * 1000.0;
    let stat_share = n_stat as f64 / n_claims.max(1) as f64;

    println!("\nclaim-extraction pilot — {model}, reasoning {reasoning}, prompt v{PROMPT_VERSION}");
    println!(
        "  {} speeches, {:.0} words: {:.0} prompt + {:.0} completion tokens ({:.0} reasoning), {:.0} s, measured cost {}",
        rows.len(), tw, tin, tout, treason, tsec, tcost.map_or("?".into(), |c| format!("${c:.4}"))
    );
    println!("  fit per speech: prompt = {pin_a:.0} + {pin_b:.3}·words; completion = {out_a:.0} + {out_b:.3}·words; seconds = {sec_a:.1} + {sec_b:.4}·words");
    println!(
        "  claims: {n_claims} ({density:.1} per 1,000 words), quotes verbatim {:.0} %, statistical/numeric {:.0} %",
        100.0 * n_verbatim as f64 / n_claims.max(1) as f64, 100.0 * stat_share
    );
    if let Some((a, b)) = price {
        println!("  list price: ${:.3} / ${:.3} per 1M in/out", a * 1e6, b * 1e6);
    }
    let mut est = Vec::new();
    for sc in scopes(conn)? {
        let tin = sc.speeches * pin_a + sc.words * pin_b;
        let tout = sc.speeches * out_a + sc.words * out_b;
        // No OpenRouter list price (e.g. claude-cli): measured (equivalent) cost per word.
        let cost = if price.is_some() { tin * p_in + tout * p_out } else { tcost.unwrap_or(0.0) / tw * sc.words };
        let secs = (sc.speeches * sec_a + sc.words * sec_b).max(0.0) / concurrency;
        let claims = sc.words / 1000.0 * density;
        println!(
            "  {:<24} {:>9.0} speeches {:>7.1} M words → {:>7.1} M in + {:>6.1} M out tokens ≈ ${:>8.2}, ≈ {} at {concurrency} parallel, ≈ {:.0} claims ({:.0} statistical)",
            sc.label, sc.speeches, sc.words / 1e6, tin / 1e6, tout / 1e6, cost, human(secs), claims, claims * stat_share
        );
        est.push(json!({
            "scope": sc.label, "speeches": sc.speeches.round(), "words": sc.words.round(),
            "prompt_tokens": tin.round(), "completion_tokens": tout.round(), "cost_usd": cost,
            "hours": secs / 3600.0, "claims": claims.round(), "statistical_claims": (claims * stat_share).round(),
        }));
    }
    let mut dens = Vec::new();
    for (p, (c, w, n)) in party_density {
        dens.push(json!({"party": p, "claims": c, "words": w, "speeches": n, "per_1000": c / w * 1000.0}));
    }
    let blocs: Vec<Value> = bloc_density
        .into_iter()
        .map(|(b, (c, w, n))| json!({"bloc": b, "claims": c, "words": w, "speeches": n, "per_1000": c / w * 1000.0}))
        .collect();
    for b in &blocs {
        println!("  pooled {:<10} {:>3} speeches {:>4.1} claims per 1,000 words", b["bloc"].as_str().unwrap_or(""), b["speeches"], b["per_1000"].as_f64().unwrap_or(0.0));
    }
    Ok(json!({
        "density_by_bloc": blocs,
        "model": model, "reasoning": reasoning, "prompt_version": PROMPT_VERSION, "system_prompt": SYSTEM,
        "concurrency": concurrency,
        "price_per_m": price.map(|(a, b)| json!({"in": a * 1e6, "out": b * 1e6})),
        "measured": {
            "speeches": rows.len(), "words": tw, "prompt_tokens": tin, "completion_tokens": tout,
            "reasoning_tokens": treason, "seconds": tsec, "cost_usd": tcost,
            "claims": n_claims, "claims_per_1000_words": density,
            "verbatim_share": n_verbatim as f64 / n_claims.max(1) as f64, "statistical_share": stat_share,
        },
        "fit": {"prompt": [pin_a, pin_b], "completion": [out_a, out_b], "seconds": [sec_a, sec_b]},
        "estimates": est,
        "density_by_party": dens,
        "speeches": speeches,
    }))
}

/// Tier C suggestion for a claim (from `claims verify`), if any.
fn suggestion(conn: &Connection, key: &str) -> Option<Value> {
    conn.query_row(
        "SELECT model, verdict, value, source_title, source_url, note FROM claim_suggest WHERE claim_key = ?1 ORDER BY created_at DESC LIMIT 1",
        [key],
        |r| {
            Ok(json!({"model": r.get::<_, String>(0)?, "verdict": r.get::<_, String>(1)?, "value": r.get::<_, Option<String>>(2)?,
                      "source_title": r.get::<_, Option<String>>(3)?, "source_url": r.get::<_, Option<String>>(4)?, "note": r.get::<_, Option<String>>(5)?}))
        },
    )
    .ok()
}

/// All measured (model, variant) runs of the current prompt version.
pub fn runs(conn: &Connection) -> Result<Vec<(String, String)>> {
    conn.execute_batch(SCHEMA)?;
    let mut st = conn.prepare("SELECT DISTINCT model, reasoning FROM claim_pilot WHERE prompt_version = ?1 ORDER BY 1, 2")?;
    Ok(st.query_map([PROMPT_VERSION], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
}

fn human(secs: f64) -> String {
    if secs < 3600.0 { format!("{:.0} min", secs / 60.0) } else if secs < 172_800.0 { format!("{:.1} h", secs / 3600.0) } else { format!("{:.1} days", secs / 86400.0) }
}

pub fn write(path: &Path, v: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_string_pretty(v)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ols_line() {
        let (a, b) = ols(&[1.0, 2.0, 3.0], &[12.0, 14.0, 16.0]);
        assert!((a - 10.0).abs() < 1e-9 && (b - 2.0).abs() < 1e-9);
    }

    #[test]
    fn verbatim_normalisation() {
        assert_eq!(norm("Die  Inflation lag bei 2,2 %!"), "die inflation lag bei 2 2");
        assert!(norm("„Das ist – so – falsch“, sagte er.").contains(&norm("das ist so falsch")));
    }
}

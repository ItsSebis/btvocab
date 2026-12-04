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

/// Extraction prompt version (1 = pilot, 2 = atomic claims + period fields). Chosen per run with
/// `claims --prompt-version`; all reads and writes of `claim_pilot` use the current value.
static PROMPT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
pub fn prompt_version() -> i64 {
    PROMPT.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn set_prompt_version(v: i64) -> Result<()> {
    anyhow::ensure!((1..=3).contains(&v), "unknown extraction prompt version {v} (1, 2 or 3)");
    PROMPT.store(v, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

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

const SYSTEM_V1: &str = r#"You extract CHECKABLE FACTUAL CLAIMS from a German Bundestag speech.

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

/// Load speeches by id (any set: pilot sample, latest speeches per party, …).
pub fn speeches_by_id(conn: &Connection, ids: &[String]) -> Result<Vec<PilotSpeech>> {
    let mut st = conn.prepare(
        "SELECT s.id, s.wahlperiode, s.party, COALESCE(s.speaker_name, ''), s.date, COALESCE(s.top_title, ''),
                m.n_tokens, s.text, s.session
         FROM speech s JOIN metrics m ON m.speech_id = s.id WHERE s.id = ?1",
    )?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(sp) = st
            .query_row([id], |r| {
                Ok(PilotSpeech {
                    id: r.get(0)?, wahlperiode: r.get(1)?, party: r.get(2)?, speaker: r.get(3)?, date: r.get(4)?,
                    top_title: r.get(5)?, words: r.get(6)?, text: r.get(7)?, session: r.get(8)?,
                })
            })
            .optional()?
        {
            out.push(sp);
        }
    }
    Ok(out)
}

/// Alpha set: the `per_party` newest debate speeches (MPs, 300–2,500 words) of each party in the
/// newest Wahlperiode (parties with ≥ 100 speeches there).
pub fn latest(conn: &Connection, per_party: usize) -> Result<Vec<PilotSpeech>> {
    let wp: u16 = conn.query_row("SELECT MAX(wahlperiode) FROM speech", [], |r| r.get(0))?;
    let sql = format!(
        "SELECT s.party, s.id FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {} AND s.role_kind IS NULL AND s.wahlperiode = ?1 AND s.party <> 'fraktionslos'
           AND m.n_tokens BETWEEN 300 AND 2500
           AND s.party IN (SELECT party FROM speech WHERE wahlperiode = ?1 GROUP BY party HAVING COUNT(*) >= 100)
         ORDER BY s.date DESC, s.id DESC",
        population()
    );
    let mut st = conn.prepare(&sql)?;
    let mut per: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for row in st.query_map([wp], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (p, id) = row?;
        let v = per.entry(p).or_default();
        if v.len() < per_party {
            v.push(id);
        }
    }
    speeches_by_id(conn, &per.into_values().flatten().collect::<Vec<_>>())
}

/// Gold set for human labelling: 30 speeches disjoint from the pilot and the alpha set — WP 21:
/// 5 each of AfD, Union, SPD, Grüne, Linke; WP 20: 3 FDP, 2 BSW. MPs, 300–1,200 words,
/// deterministic (hash), so the same 30 speeches come back every time.
pub fn gold(conn: &Connection) -> Result<Vec<PilotSpeech>> {
    const GOLD: &[(u16, &str, usize)] = &[
        (21, "AfD", 5), (21, "CDU/CSU", 5), (21, "SPD", 5), (21, "BÜNDNIS 90/DIE GRÜNEN", 5), (21, "DIE LINKE", 5),
        (20, "FDP", 3), (20, "BSW", 2),
    ];
    let exclude: std::collections::HashSet<String> = sample(conn)?.into_iter().chain(latest(conn, 3)?).map(|s| s.id).collect();
    let sql = format!(
        "SELECT s.id FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {} AND s.role_kind IS NULL AND s.wahlperiode = ?1 AND s.party = ?2 AND m.n_tokens BETWEEN 300 AND 1200",
        population()
    );
    let mut st = conn.prepare(&sql)?;
    let mut ids = Vec::new();
    for &(wp, party, k) in GOLD {
        let mut v: Vec<String> = st.query_map(params![wp, party], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        v.retain(|id| !exclude.contains(id));
        v.sort_by_key(|id| crate::llmjobs::fnv(&format!("gold:{id}")));
        ids.extend(v.into_iter().take(k));
    }
    speeches_by_id(conn, &ids)
}

/// Speech set by name: "pilot" (fixed sample), "gold" (30 for human labelling) or "latest:N".
pub fn speech_set(conn: &Connection, name: &str) -> Result<Vec<PilotSpeech>> {
    match name.split_once(':') {
        None if name == "pilot" => sample(conn),
        None if name == "gold" => gold(conn),
        Some(("latest", n)) => latest(conn, n.parse()?),
        _ => anyhow::bail!("unknown speech set {name} (pilot | latest:N)"),
    }
}

pub(crate) fn population() -> String {
    population_where(&SummaryOptions {
        wahlperioden: vec![],
        min_tokens: 50,
        exclude_government: false,
        min_speakers: 0,
        bootstrap_iters: 0,
        by_bloc: false,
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


const SYSTEM_V2: &str = r#"You extract CHECKABLE FACTUAL CLAIMS from a German Bundestag speech, for later fact-checking.

A checkable factual claim asserts something about the past or present that can be verified against a record: a number or statistic, a historical event, what a law, court ruling, motion or official document says, what a named person or institution said or did, or a factual comparison.

UNIT — one claim = one checkable statement: one subject, one statement, one time reference.
- Several numbers about the same subject and period form ONE claim ("7 Millionen Binnenvertriebene und 5 Millionen Flüchtlinge" = one claim about displacement).
- Different subjects or periods are separate claims.
- Do not split one sentence into fragments; do not merge different topics.

NOT claims (skip them):
- opinions and evaluations ("katastrophal", "gescheitert", "ein guter Tag"),
- demands, plans, intentions, goals and promises ("wir werden", "wir wollen an 100 Milliarden herangehen"),
- predictions and hypotheticals,
- causal attributions and motives ("dank unserer Politik", "weil die Regierung versagt hat") — but a factual core in the same sentence (e.g. a figure) is a claim,
- personal anecdotes and perceptions of the speaker ("als ich den Antrag las", "ich war gestern in …"),
- rhetorical questions, procedural remarks and steps (referral to a committee, order of votes), thanks, greetings.
Descriptions of a motion, bill or the opponent's proposal ARE claims (type "rechtlich"; source: the Drucksache or the law).

Return JSON only, no prose:
{"claims":[{"q":"<verbatim quote from the speech, max 30 words>","c":"<the claim as one neutral, self-contained German sentence: who/what, when, where>","t":"statistik|historisch|rechtlich|zitat|ereignis|vergleich","num":<true if it contains a number or amount>,"quantity":"<the number(s) as stated, or empty>","unit":"<unit, e.g. Prozent, Euro, Personen, or empty>","ref_period":"<period the claim refers to, e.g. 2024, Oktober 2025, seit 2020, aktuell (= at the speech date), or empty>","ref_area":"<Deutschland, EU, Bayern, Welt … or empty>","src":"<most specific official source to check it, e.g. 'Destatis Verbraucherpreisindex', 'BAMF Asylgeschäftsstatistik', 'Drucksache 21/1234'; empty if unclear>"}]}

Rules: copy quotes exactly (same words, same spelling); list each claim ONLY ONCE — never repeat an entry; at most 25 claims, the most specific first; if there are none return {"claims":[]}."#;

const SYSTEM_V3: &str = r#"You extract CHECKABLE FACTUAL CLAIMS from a German Bundestag speech, for later fact-checking. The speech is given as numbered sentences "[n] ...".

A checkable factual claim asserts something about the past or present that can be verified against a record: a number or statistic, a historical event, what a law, court ruling, motion or official document says, what a named person or institution said or did, or a factual comparison.

UNIT — one claim = one checkable statement: one subject, one statement, one time reference.
- Several numbers about the same subject and period form ONE claim ("7 Millionen Binnenvertriebene und 5 Millionen Flüchtlinge" = one claim about displacement).
- Different subjects or periods are separate claims.
- Do not split one sentence into fragments; do not merge different topics.

NOT claims (skip them):
- opinions and evaluations ("katastrophal", "gescheitert", "ein guter Tag"),
- demands, plans, intentions, goals and promises ("wir werden", "wir wollen an 100 Milliarden herangehen"),
- predictions and hypotheticals,
- causal attributions and motives ("dank unserer Politik", "weil die Regierung versagt hat") — but a factual core in the same sentence (e.g. a figure) is a claim,
- personal anecdotes and perceptions of the speaker ("als ich den Antrag las", "ich war gestern in …"),
- rhetorical questions, procedural remarks and steps (referral to a committee, order of votes), thanks, greetings.
Descriptions of a motion, bill or the opponent's proposal ARE claims (type "rechtlich"; source: the Drucksache or the law).

Return JSON only, no prose. Be brief: no quotes, the sentence numbers locate the claim.
{"claims":[{"s":[<number(s) of the sentence(s) that state the claim, usually one>],"c":"<the claim as one neutral, self-contained German sentence: who/what, when, where>","t":"statistik|historisch|rechtlich|zitat|ereignis|vergleich","p":"<period the claim refers to, e.g. 2024, Oktober 2025, seit 2020, aktuell (= at the speech date), or empty>"}]}

Rules: only sentence numbers that exist in this speech; list each claim ONLY ONCE — never repeat an entry; at most 25 claims, the most specific first; if there are none return {"claims":[]}."#;


/// System prompt of the current extraction prompt version.
pub fn system_prompt() -> &'static str {
    system_prompt_v(prompt_version())
}

fn system_prompt_v(version: i64) -> &'static str {
    match version {
        3.. => SYSTEM_V3,
        2 => SYSTEM_V2,
        _ => SYSTEM_V1,
    }
}

const BATCH_FORMAT: &str = r#"

INPUT FORMAT: several speeches, each starting with a line "=== <id>". Extract claims for each speech separately (quotes only from that speech). Return one entry per speech, also when it has no claims:
{"speeches":[{"id":"<id>","claims":[ ...claims as specified above... ]}]}"#;

const BATCH_SCHEMA_V1: &str = r#"{"type":"object","properties":{"speeches":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"claims":{"type":"array","items":{"type":"object","properties":{"q":{"type":"string"},"c":{"type":"string"},"t":{"type":"string","enum":["statistik","historisch","rechtlich","zitat","ereignis","vergleich"]},"num":{"type":"boolean"},"src":{"type":"string"}},"required":["q","c","t","num","src"]}}},"required":["id","claims"]}}},"required":["speeches"]}"#;

const BATCH_SCHEMA_V2: &str = r#"{"type":"object","properties":{"speeches":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"claims":{"type":"array","items":{"type":"object","properties":{"q":{"type":"string"},"c":{"type":"string"},"t":{"type":"string","enum":["statistik","historisch","rechtlich","zitat","ereignis","vergleich"]},"num":{"type":"boolean"},"quantity":{"type":"string"},"unit":{"type":"string"},"ref_period":{"type":"string"},"ref_area":{"type":"string"},"src":{"type":"string"}},"required":["q","c","t","num","quantity","unit","ref_period","ref_area","src"]}}},"required":["id","claims"]}}},"required":["speeches"]}"#;

const BATCH_SCHEMA_V3: &str = r#"{"type":"object","properties":{"speeches":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"claims":{"type":"array","items":{"type":"object","properties":{"s":{"type":"array","items":{"type":"integer","minimum":1}},"c":{"type":"string"},"t":{"type":"string","enum":["statistik","historisch","rechtlich","zitat","ereignis","vergleich"]},"p":{"type":"string"}},"required":["s","c","t","p"]}}},"required":["id","claims"]}}},"required":["speeches"]}"#;

fn batch_schema_v(version: i64) -> &'static str {
    match version {
        3.. => BATCH_SCHEMA_V3,
        2 => BATCH_SCHEMA_V2,
        _ => BATCH_SCHEMA_V1,
    }
}

/// Sentences of a speech as numbered for prompt v3 (same splitting as the gold set:
/// `text::sentences`, trimmed, non-empty; numbered from 1).
pub fn numbered_sentences(text: &str) -> Vec<&str> {
    crate::text::sentences(text).into_iter().map(str::trim).filter(|x| !x.is_empty()).collect()
}

/// Prompt v3 reply → the stored claim format shared by all versions: `q` = the referenced
/// sentences verbatim (so quotes are always genuine), `num` = the claim contains a digit,
/// `ref_period` = `p`, `s` kept (1-based sentence numbers). Claims without a valid sentence
/// number are dropped.
pub fn expand_v3(text: &str, claims: &Value) -> Value {
    let sents = numbered_sentences(text);
    let out: Vec<Value> = claims
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let mut ns: Vec<usize> = c["s"]
                .as_array()?
                .iter()
                .filter_map(|n| n.as_u64())
                .map(|n| n as usize)
                .filter(|n| (1..=sents.len()).contains(n))
                .collect();
            ns.sort_unstable();
            ns.dedup();
            if ns.is_empty() {
                return None;
            }
            let q = ns.iter().map(|n| sents[n - 1]).collect::<Vec<_>>().join(" ");
            let claim = c["c"].as_str().unwrap_or("");
            Some(json!({
                "q": q, "c": claim, "t": c["t"], "num": claim.chars().any(|ch| ch.is_ascii_digit()),
                "ref_period": c["p"].as_str().unwrap_or(""), "src": "", "s": ns,
            }))
        })
        .collect();
    json!({ "claims": out })
}

/// Fixed pipeline versions for the night runner (later stored in `night_config`).
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Pipeline {
    /// CLI alias of the extraction model, e.g. "haiku"; stored as `claude-cli/<m>`.
    pub extract_model: String,
    /// Extraction variant `batch<N>` (column `claim_pilot.reasoning`).
    pub batch: usize,
    /// Extraction prompt version.
    pub prompt_version: i64,
    pub faith_model: String,
    pub check_model: String,
    pub check_version: i64,
    /// M9: reuse an earlier check of the same claim (audited confidence ≥ this gate, or a human
    /// confirmation) instead of a new call. None = always check.
    pub reuse_gate: Option<i64>,
}

impl Pipeline {
    /// `claim_pilot.model` of the extraction run.
    pub fn ref_model(&self) -> String {
        format!("claude-cli/{}", self.extract_model)
    }
    /// `claim_pilot.reasoning` of the extraction run.
    pub fn ref_variant(&self) -> String {
        format!("batch{}", self.batch)
    }
}

/// What one job (one `claude -p` call) used.
#[derive(Debug, Default, Clone)]
#[allow(dead_code)]
pub struct JobUsage {
    pub cost_equiv: f64,
    pub seconds: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub calls: u32,
    pub model_ids: String,
}

impl JobUsage {
    fn of(r: &crate::claudecli::CliReply) -> JobUsage {
        JobUsage {
            cost_equiv: r.cost_equiv,
            seconds: r.seconds,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            calls: 1,
            model_ids: r.model_ids.clone(),
        }
    }
}

/// One `claude -p` call for up to `p.batch` speeches. Returns the usage and the ids that were
/// stored; ids missing from the reply are not returned (the caller leaves them pending). Usage is
/// split over the speeches of the call by word share. Stored as model `claude-cli/<model>`,
/// variant `batch<N>` (always `p.batch`, even for a shorter last chunk). Errors of
/// `claudecli::run` are returned unchanged (`claudecli::limit_hit` works on them).
pub fn extract_job(conn: &Connection, data_dir: &Path, p: &Pipeline, speeches: &[PilotSpeech]) -> Result<(JobUsage, Vec<String>)> {
    conn.execute_batch(SCHEMA)?;
    let (model, mname, variant) = (p.extract_model.as_str(), p.ref_model(), p.ref_variant());
    let system = format!("{}{BATCH_FORMAT}", system_prompt_v(p.prompt_version));
    let user: String = speeches.iter().map(|s| format!("=== {}\n{}\n\n", s.id, user_prompt_v(s, p.prompt_version))).collect();
    let r = crate::claudecli::run(
        data_dir,
        &crate::claudecli::CliCall { model, system: &system, user: &user, schema: batch_schema_v(p.prompt_version), tools: "", timeout: std::time::Duration::from_secs(1200) },
    )?;
    let words: f64 = speeches.iter().map(|s| s.words as f64).sum();
    let empty = vec![];
    let got = r.value["speeches"].as_array().unwrap_or(&empty);
    eprintln!(
        "  claude -p {model}: {} speeches, {:.0} words → {} in / {} out tokens, {:.1} s, {} turns, ≈ ${:.4} list-price equivalent",
        speeches.len(), words, r.input_tokens, r.output_tokens, r.seconds, r.turns, r.cost_equiv
    );
    let mut stored = Vec::new();
    for s in speeches {
        let Some(e) = got.iter().find(|e| e["id"] == s.id.as_str()) else {
            eprintln!("    {}: missing from the reply — retried on the next run", s.id);
            continue;
        };
        let share = s.words as f64 / words;
        let reply = if p.prompt_version >= 3 {
            dedupe(expand_v3(&s.text, &e["claims"]))
        } else {
            dedupe(serde_json::json!({"claims": e["claims"].clone()}))
        };
        conn.execute(
            "INSERT INTO claim_pilot VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, ?10, ?11)",
            params![
                s.id, mname, p.prompt_version, variant, s.words, (r.input_tokens as f64 * share).round() as i64,
                (r.output_tokens as f64 * share).round() as i64, r.cost_equiv * share, r.seconds * share,
                reply.to_string(), crate::fetch::now_iso()
            ],
        )?;
        stored.push(s.id.clone());
    }
    Ok((JobUsage::of(&r), stored))
}

/// Pilot via the Claude Code CLI (`claude -p`, subscription): `batch` speeches per call. Usage is
/// split over the speeches of a call by word share. Stored as model `claude-cli/<model>`,
/// variant `batch<N>` (column `reasoning`). Thin loop over `extract_job`.
pub fn run_cli(conn: &Connection, data_dir: &Path, model: &str, batch: usize, set: &[PilotSpeech]) -> Result<usize> {
    conn.execute_batch(SCHEMA)?;
    let p = Pipeline {
        extract_model: model.to_string(),
        batch,
        prompt_version: prompt_version(),
        faith_model: String::new(),
        check_model: String::new(),
        check_version: 0,
        reuse_gate: None,
    };
    let (mname, variant) = (p.ref_model(), p.ref_variant());
    let mut todo = Vec::new();
    for s in set.iter().cloned() {
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND prompt_version = ?3 AND reasoning = ?4",
                params![s.id, mname, p.prompt_version, variant],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            todo.push(s);
        }
    }
    let mut done = 0;
    for chunk in todo.chunks(batch.max(1)) {
        match extract_job(conn, data_dir, &p, chunk) {
            Ok((_, stored)) => done += stored.len(),
            Err(e) => match crate::claudecli::limit_hit(&e) {
                Some(l) => {
                    eprintln!("  {l} — stopping");
                    break;
                }
                None => return Err(e),
            },
        }
    }
    Ok(done)
}


pub const CHECK_VERSION: i64 = 9;

const CHECK_SYSTEM_V2: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides.

SOURCES — search by reputation and use the most reputable source you can find:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only as a pointer to a better source, never as the only basis for "bestätigt" or "widerlegt".
Search for a tier-1 source first; go down the list only if none exists.

RULES:
- The speech date is the reference: judge against what was known on that date. Ignore data published after the speech date (if only later data exists, say so and lower the confidence). Official figures get revised; a claim that matched the figures of its time is "bestätigt".
- Tolerance: the precision the speaker used ("rund", "über", "fast", rounding).
- Evidence strictly per claim id: never use evidence of one claim for another.
- Claims with several parts: "bestätigt" only if all parts hold; "ungenau" if the core holds but a part is off or unsourced.
- If you cannot find a reputable source: "nicht prüfbar". Never guess. Cite only pages that you actually found.
- Opinions or predictions that slipped through: "nicht prüfbar" with a note.

At the END of each result, be transparent: give "confidence" (0–100 %) = how sure you are that your suggested verdict is right, judging your own research self-critically (source tier, whether the source matches the claim's time and definition, whether you actually read the number in the source, ambiguities). Explain it in "confidence_reason". Typical: official source read directly, exact match → 85–95; only media or Wikipedia → at most 60; conflicting or later data → at most 40.

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<date or period>"}],"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SCHEMA_V2: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"value":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"url":{"type":"string"},"publisher":{"type":"string"},"tier":{"type":"string","enum":["amtlich","wissenschaftlich","etablierte Medien","sonstige"]},"published":{"type":"string"}},"required":["title","url","publisher","tier","published"]}},"note":{"type":"string"},"confidence":{"type":"integer","minimum":0,"maximum":100},"confidence_reason":{"type":"string"}},"required":["id","verdict","value","sources","note","confidence","confidence_reason"]}}},"required":["results"]}"#;


const CHECK_SYSTEM_V3: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides. Your output is audited automatically: every URL is fetched and every evidence quote is searched in the page.

SOURCES — search by reputation, best first:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de, bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only a pointer to a better source; never the basis of a verdict.

METHOD (follow in order):
1. Search for a tier-1 source. OPEN it with WebFetch and find the exact figure or passage. A search-result snippet is not reading; mark such sources "ausschnitt".
2. Prefer HTML pages over PDFs when both exist (PDFs often cannot be read).
3. Copy "evidence_quote" VERBATIM from the opened page: the sentence or table cell that contains the figure (max. 300 characters, same words and digits). If you did not read it in the page, leave evidence_quote empty — never paraphrase or reconstruct it.
4. Never derive a number you could not read (e.g. an index value for a month from a base-year definition). If you must calculate, read every input and set "derived": true.
5. Compare with the claim at the SPEECH DATE: only data published on or before the speech date counts; if only later data exists, say so and set time_match "nein".
6. Definitions must match (persons vs households, registered vs estimated, stock vs cumulative, gross vs net). A definitional mismatch makes a claim "ungenau", not "widerlegt".

VERDICTS:
- "bestätigt": the figure/fact matches within the speaker's precision ("rund", "über", rounding), with a source you read.
- "ungenau": the core holds but a part is off, outdated, differently defined or unsourced.
- "widerlegt": ONLY if a tier-1 or tier-2 source that you read in full, with matching time and definition, clearly contradicts the claim — or two independent tier-3 sources do. Otherwise use "ungenau" or "nicht prüfbar".
- "nicht prüfbar": no reputable source found, or the claim is an opinion, prediction or causal attribution.
Multi-part claims: judge each part; "bestätigt" only if all parts hold. Evidence strictly per claim id.

CHECKLIST (facts about your research, filled honestly — used to compute an independent confidence):
- time_match: "ja" | "teilweise" | "nein"; definition_match: "ja" | "teilweise" | "nein"; derived: true|false; independent_sources: number of independent reputable sources that support your verdict.

CONFIDENCE at the end (0–100 %): how likely your suggested verdict is right. Judge your own research self-critically: did you read the number in the full source, does time and definition match, would an expert disagree? Confidence must follow from the evidence, not from wanting to sound sure. Explain in "confidence_reason".

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<YYYY-MM-DD or period>","read":"volltext|ausschnitt","evidence_quote":"<verbatim from the page or empty>"}],"checklist":{"time_match":"ja|teilweise|nein","definition_match":"ja|teilweise|nein","derived":false,"independent_sources":0},"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SCHEMA_V3: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"value":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"url":{"type":"string"},"publisher":{"type":"string"},"tier":{"type":"string","enum":["amtlich","wissenschaftlich","etablierte Medien","sonstige"]},"published":{"type":"string"},"read":{"type":"string","enum":["volltext","ausschnitt"]},"evidence_quote":{"type":"string"}},"required":["title","url","publisher","tier","published","read","evidence_quote"]}},"checklist":{"type":"object","properties":{"time_match":{"type":"string","enum":["ja","teilweise","nein"]},"definition_match":{"type":"string","enum":["ja","teilweise","nein"]},"derived":{"type":"boolean"},"independent_sources":{"type":"integer","minimum":0}},"required":["time_match","definition_match","derived","independent_sources"]},"note":{"type":"string"},"confidence":{"type":"integer","minimum":0,"maximum":100},"confidence_reason":{"type":"string"}},"required":["id","verdict","value","sources","checklist","note","confidence","confidence_reason"]}}},"required":["results"]}"#;

const CHECK_SYSTEM_V4: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides. Your output is audited automatically: every URL is fetched and every evidence quote is searched in the page.

SOURCES — search by reputation, best first:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de, bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only a pointer to a better source; never the basis of a verdict.

METHOD (follow in order):
1. Search for a tier-1 source. OPEN it with WebFetch and find the exact figure or passage. A search-result snippet is not reading; mark such sources "ausschnitt".
   If an official page cannot be opened (error, PDF, too large), try the HTML alternatives before giving up: the press release (Destatis "Pressemitteilungen", BAMF "Meldungen", BA "Presse"), the GENESIS table page, the bundestag.de/dip text page, or the agency's data portal page for that series.
2. Prefer HTML pages over PDFs when both exist (PDFs often cannot be read).
2a. Before "nicht prüfbar", make at least three different searches (other wording, German and English, the agency's name plus the indicator). Record what you tried in the note.
3. Copy "evidence_quote" VERBATIM from the opened page: the sentence or table cell that contains the figure (max. 300 characters, same words and digits). If you did not read it in the page, leave evidence_quote empty — never paraphrase or reconstruct it.
4. Never derive a number you could not read (e.g. an index value for a month from a base-year definition). If you must calculate, read every input and set "derived": true.
5. Compare with the claim at the SPEECH DATE: only data published on or before the speech date counts; if only later data exists, say so and set time_match "nein".
6. Definitions must match (persons vs households, registered vs estimated, stock vs cumulative, gross vs net). A definitional mismatch makes a claim "ungenau", not "widerlegt".

VERDICTS:
- "bestätigt": the figure/fact matches within the speaker's precision ("rund", "über", rounding), with a source you read.
- "ungenau": the core holds but a part is off, outdated, differently defined or unsourced.
- "widerlegt": ONLY if a tier-1 or tier-2 source that you read in full, with matching time and definition, clearly contradicts the claim — or two independent tier-3 sources do. Otherwise use "ungenau" or "nicht prüfbar".
- "nicht prüfbar": no reputable source found, or the claim is an opinion, prediction or causal attribution.
Multi-part claims: judge each part; "bestätigt" only if all parts hold. Evidence strictly per claim id.

CHECKLIST (facts about your RESEARCH, not about the claim — filled honestly, used to compute an independent confidence):
- source_period_ok: "ja" | "teilweise" | "nein" — is your main evidence the data that was valid on the speech date, for the period the claim refers to? (A claim that is outdated or uses another definition can still be judged with a perfectly fitting source: then "ja".)
- claim_ambiguous: true if the claim's wording allows several readings that would change the verdict.
- derived: true if you calculated a figure instead of reading it.
- independent_sources: number of independent reputable sources (tier 1–3) that you opened and that support your verdict.

CONFIDENCE at the end (0–100 %): how likely your suggested verdict is right. Judge your own research self-critically: did you read the number in the full source, does time and definition match, would an expert disagree? Confidence must follow from the evidence, not from wanting to sound sure. Explain in "confidence_reason".

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<YYYY-MM-DD or period>","read":"volltext|ausschnitt","evidence_quote":"<verbatim from the page or empty>"}],"checklist":{"source_period_ok":"ja|teilweise|nein","claim_ambiguous":false,"derived":false,"independent_sources":0},"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SYSTEM_V6: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides. Your output is audited automatically: every URL is fetched and every evidence quote is searched in the page.

SOURCES — search by reputation, best first:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de, bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only a pointer to a better source; never the basis of a verdict.

METHOD (follow in order):
1. Search for a tier-1 source. OPEN it with WebFetch and find the exact figure or passage. A search-result snippet is not reading; mark such sources "ausschnitt".
   If an official page cannot be opened (error, PDF, too large), try the HTML alternatives before giving up: the press release (Destatis "Pressemitteilungen", BAMF "Meldungen", BA "Presse"), the GENESIS table page, the bundestag.de/dip text page, or the agency's data portal page for that series.
2. Prefer HTML pages over PDFs when both exist (PDFs often cannot be read).
2a. Before "nicht prüfbar", make at least three different searches (other wording, German and English, the agency's name plus the indicator). Record what you tried in the note.
3. Copy "evidence_quote" VERBATIM from the opened page: the sentence or table cell that contains the figure (max. 300 characters, same words and digits). If you did not read it in the page, leave evidence_quote empty — never paraphrase or reconstruct it.
4. Never derive a number you could not read (e.g. an index value for a month from a base-year definition). If you must calculate, read every input and set "derived": true.
5. Compare with the claim at the SPEECH DATE. "sources" may ONLY contain pages published on or before the speech date, or data tables whose figure for the relevant period was available on that date (say so in "published", e.g. "Tabelle, Wert für 2024 veröffentlicht 2025-03-14"). Later data must not be a source: mention it, if useful, only in the note ("Nach der Rede veröffentlicht: …"). If no source from before the speech date exists, the verdict is "nicht prüfbar".
6. Definitions must match (persons vs households, registered vs estimated, stock vs cumulative, gross vs net). A definitional mismatch makes a claim "ungenau", not "widerlegt".

VERDICTS:
- "bestätigt": the figure/fact matches within the speaker's precision ("rund", "über", rounding), with a source you read.
- "ungenau": the core holds but a part is off, outdated, differently defined or unsourced.
- "widerlegt": ONLY if a tier-1 or tier-2 source that you read in full, with matching time and definition, clearly contradicts the claim — or two independent tier-3 sources do. Otherwise use "ungenau" or "nicht prüfbar".
- "nicht prüfbar": no reputable source found, or the claim is an opinion, prediction or causal attribution.
Multi-part claims: judge each part; "bestätigt" only if all parts hold. Evidence strictly per claim id.

CHECKLIST (facts about your RESEARCH, not about the claim — filled honestly, used to compute an independent confidence):
- source_period_ok: "ja" | "teilweise" | "nein" — is your main evidence the data that was valid on the speech date, for the period the claim refers to? (A claim that is outdated or uses another definition can still be judged with a perfectly fitting source: then "ja".)
- claim_ambiguous: true if the claim's wording allows several readings that would change the verdict.
- derived: true if you calculated a figure instead of reading it.
- independent_sources: number of independent reputable sources (tier 1–3) that you opened and that support your verdict.

CONFIDENCE at the end (0–100 %): how likely your suggested verdict is right. Judge your own research self-critically: did you read the number in the full source, does time and definition match, would an expert disagree? Confidence must follow from the evidence, not from wanting to sound sure. Explain in "confidence_reason".

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<YYYY-MM-DD or period>","read":"volltext|ausschnitt","evidence_quote":"<verbatim from the page or empty>"}],"checklist":{"source_period_ok":"ja|teilweise|nein","claim_ambiguous":false,"derived":false,"independent_sources":0},"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SCHEMA_V4: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"value":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"url":{"type":"string"},"publisher":{"type":"string"},"tier":{"type":"string","enum":["amtlich","wissenschaftlich","etablierte Medien","sonstige"]},"published":{"type":"string"},"read":{"type":"string","enum":["volltext","ausschnitt"]},"evidence_quote":{"type":"string"}},"required":["title","url","publisher","tier","published","read","evidence_quote"]}},"checklist":{"type":"object","properties":{"source_period_ok":{"type":"string","enum":["ja","teilweise","nein"]},"claim_ambiguous":{"type":"boolean"},"derived":{"type":"boolean"},"independent_sources":{"type":"integer","minimum":0}},"required":["source_period_ok","claim_ambiguous","derived","independent_sources"]},"note":{"type":"string"},"confidence":{"type":"integer","minimum":0,"maximum":100},"confidence_reason":{"type":"string"}},"required":["id","verdict","value","sources","checklist","note","confidence","confidence_reason"]}}},"required":["results"]}"#;

const CHECK_SYSTEM_V7: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides. Your output is audited automatically: every URL is fetched and every evidence quote is searched in the page.

SOURCES — search by reputation, best first:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de, bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only a pointer to a better source; never the basis of a verdict.

METHOD (follow in order):
1. Search for a tier-1 source. OPEN it with WebFetch and find the exact figure or passage. A search-result snippet is not reading; mark such sources "ausschnitt".
   If an official page cannot be opened (error, PDF, too large), try the HTML alternatives before giving up: the press release (Destatis "Pressemitteilungen", BAMF "Meldungen", BA "Presse"), the GENESIS table page, the bundestag.de/dip text page, or the agency's data portal page for that series.
2. Prefer HTML pages over PDFs when both exist (PDFs often cannot be read).
2a. Before "nicht prüfbar", make at least three different searches (other wording, German and English, the agency's name plus the indicator). Record what you tried in the note.
3. Copy "evidence_quote" VERBATIM from the opened page: the sentence or table cell that contains the figure (max. 300 characters, same words and digits). If you did not read it in the page, leave evidence_quote empty — never paraphrase or reconstruct it.
4. Never derive a number you could not read (e.g. an index value for a month from a base-year definition). If you must calculate, read every input and set "derived": true.
5. Judge the claim at the SPEECH DATE: the verdict must rest only on data that was available on that date. You MAY list later sources for context, but set "after_speech": true for them, and they must not change the verdict. Give the publication date of every source in "published" (YYYY-MM-DD if known).
6. Definitions must match (persons vs households, registered vs estimated, stock vs cumulative, gross vs net). A definitional mismatch makes a claim "ungenau", not "widerlegt".

VERDICTS:
- "bestätigt": the figure/fact matches within the speaker's precision ("rund", "über", rounding), with a source you read.
- "ungenau": the core holds but a part is off, outdated, differently defined or unsourced.
- "widerlegt": ONLY if a tier-1 or tier-2 source that you read in full, with matching time and definition, clearly contradicts the claim — or two independent tier-3 sources do. Otherwise use "ungenau" or "nicht prüfbar".
- "nicht prüfbar": no reputable source found, or the claim is an opinion, prediction or causal attribution.
Multi-part claims: judge each part; "bestätigt" only if all parts hold. Evidence strictly per claim id.

CHECKLIST (facts about your RESEARCH, not about the claim — filled honestly, used to compute an independent confidence):
- source_period_ok: "ja" | "teilweise" | "nein" — is your main evidence the data that was valid on the speech date, for the period the claim refers to? (A claim that is outdated or uses another definition can still be judged with a perfectly fitting source: then "ja".)
- claim_ambiguous: true if the claim's wording allows several readings that would change the verdict.
- derived: true if you calculated a figure instead of reading it.
- independent_sources: number of independent reputable sources (tier 1–3) that you opened and that support your verdict.

CONFIDENCE at the end (0–100 %): how likely your suggested verdict is right. Judge your own research self-critically: did you read the number in the full source, does time and definition match, would an expert disagree? Confidence must follow from the evidence, not from wanting to sound sure. Explain in "confidence_reason".

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<YYYY-MM-DD or period>","read":"volltext|ausschnitt","after_speech":false,"evidence_quote":"<verbatim from the page or empty>"}],"checklist":{"source_period_ok":"ja|teilweise|nein","claim_ambiguous":false,"derived":false,"independent_sources":0},"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SCHEMA_V7: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"value":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"url":{"type":"string"},"publisher":{"type":"string"},"tier":{"type":"string","enum":["amtlich","wissenschaftlich","etablierte Medien","sonstige"]},"published":{"type":"string"},"read":{"type":"string","enum":["volltext","ausschnitt"]},"after_speech":{"type":"boolean"},"evidence_quote":{"type":"string"}},"required":["title","url","publisher","tier","published","read","after_speech","evidence_quote"]}},"checklist":{"type":"object","properties":{"source_period_ok":{"type":"string","enum":["ja","teilweise","nein"]},"claim_ambiguous":{"type":"boolean"},"derived":{"type":"boolean"},"independent_sources":{"type":"integer","minimum":0}},"required":["source_period_ok","claim_ambiguous","derived","independent_sources"]},"note":{"type":"string"},"confidence":{"type":"integer","minimum":0,"maximum":100},"confidence_reason":{"type":"string"}},"required":["id","verdict","value","sources","checklist","note","confidence","confidence_reason"]}}},"required":["results"]}"#;

const CHECK_SYSTEM_V9: &str = r#"You assist a human fact-checker. You check factual claims from German Bundestag speeches. You only draft suggestions; a human decides. Your output is audited automatically: every URL is fetched and every evidence quote is searched in the page.

SOURCES — search by reputation, best first:
1. "amtlich": official primary sources — Destatis/GENESIS, Bundesagentur für Arbeit, Bundesbank, Eurostat, BAMF, ministries, bundeshaushalt.de, gesetze-im-internet.de, Bundesgesetzblatt, courts, Bundestag documents (dip.bundestag.de, bundestag.de), UN agencies (UNHCR, WHO, OECD, IMF, World Bank).
2. "wissenschaftlich": peer-reviewed studies, research institutes (DIW, ifo, IW, IAB, SWP, Max-Planck, Fraunhofer).
3. "etablierte Medien": established news outlets and professional fact-checkers (dpa, tagesschau, FAZ, SZ, Spiegel, Zeit, Reuters, AFP, CORRECTIV).
4. "sonstige": everything else (Wikipedia, blogs, lobby groups, party websites) — only a pointer to a better source; never the basis of a verdict.

METHOD (follow in order):
1. Search for a tier-1 source. OPEN it with WebFetch and find the exact figure or passage. A search-result snippet is not reading; mark such sources "ausschnitt".
   If an official page cannot be opened (error, PDF, too large), try the HTML alternatives before giving up: the press release (Destatis "Pressemitteilungen", BAMF "Meldungen", BA "Presse"), the GENESIS table page, the bundestag.de/dip text page, or the agency's data portal page for that series.
2. Prefer HTML pages over PDFs when both exist (PDFs often cannot be read).
2a. Before "nicht prüfbar", make at least three different searches (other wording, German and English, the agency's name plus the indicator). Record what you tried in the note.
3. Copy "evidence_quote" VERBATIM from the opened page: the sentence or table cell that contains the figure (max. 300 characters, same words and digits). If you did not read it in the page, leave evidence_quote empty — never paraphrase or reconstruct it.
4. Never derive a number you could not read (e.g. an index value for a month from a base-year definition). If you must calculate, read every input and set "derived": true.
5. DATE RULE — judge whether the claim is TRUE FOR ITS REFERENCE PERIOD, using the best data available TODAY:
   - The reference period is the period the claim is about ("Bezugszeitraum" in the input; if it is empty or "aktuell", the period current at the speech date). Name it in "ref_period".
   - Later publications ARE allowed and preferred when they are more complete or revised (final figures, revised statistics, court rulings published later). Set "after_speech": true for every source published after the speech date, and give each source's publication date in "published" (YYYY-MM-DD if known).
   - Separately, state in "known_at_speech" whether your verdict could already be supported by sources published on or before the speech date: "ja" (you found such a source), "nein" (the supporting data only appeared later, e.g. the figure was revised or first published after the speech), "unklar" (you could not tell). This is a note for readers ("damals belegbar"); it never changes the verdict.
   - A claim that matched the preliminary figures of its time but is off against today's revised figures is judged against today's figures; explain the difference in the note.
6. Definitions must match (persons vs households, registered vs estimated, stock vs cumulative, gross vs net). A definitional mismatch makes a claim "ungenau", not "widerlegt".

VERDICTS:
- "bestätigt": the figure/fact matches within the speaker's precision ("rund", "über", rounding), with a source you read.
- "ungenau": the core holds but a part is off, outdated, differently defined or unsourced.
- "widerlegt": ONLY if a tier-1 or tier-2 source that you read in full, with matching time and definition, clearly contradicts the claim — or two independent tier-3 sources do. Otherwise use "ungenau" or "nicht prüfbar".
- "nicht prüfbar": no reputable source found, or the claim is an opinion, prediction or causal attribution.
Multi-part claims: judge each part; "bestätigt" only if all parts hold. Evidence strictly per claim id.

CHECKLIST (facts about your RESEARCH, not about the claim — filled honestly, used to compute an independent confidence):
- source_period_ok: "ja" | "teilweise" | "nein" — does your main evidence cover exactly the claim's reference period? (A claim that is outdated or uses another definition can still be judged with a perfectly fitting source: then "ja".)
- claim_ambiguous: true if the claim's wording allows several readings that would change the verdict.
- derived: true if you calculated a figure instead of reading it.
- independent_sources: number of independent reputable sources (tier 1–3) that you opened and that support your verdict.

CONFIDENCE at the end (0–100 %): how likely your suggested verdict is right. Judge your own research self-critically: did you read the number in the full source, does time and definition match, would an expert disagree? Confidence must follow from the evidence, not from wanting to sound sure. Explain in "confidence_reason".

Return one result per claim id:
{"results":[{"id":"<id>","verdict":"bestätigt|ungenau|widerlegt|nicht prüfbar","ref_period":"<reference period you judged>","known_at_speech":"ja|nein|unklar","value":"<what the best source says, with reference period>","sources":[{"title":"","url":"","publisher":"","tier":"amtlich|wissenschaftlich|etablierte Medien|sonstige","published":"<YYYY-MM-DD or period>","read":"volltext|ausschnitt","after_speech":false,"evidence_quote":"<verbatim from the page or empty>"}],"checklist":{"source_period_ok":"ja|teilweise|nein","claim_ambiguous":false,"derived":false,"independent_sources":0},"note":"<two or three neutral German sentences explaining the verdict>","confidence":<0-100>,"confidence_reason":"<one or two German sentences, self-critical>"}]}"#;

const CHECK_SCHEMA_V9: &str = r#"{"type":"object","properties":{"results":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"},"verdict":{"type":"string","enum":["bestätigt","ungenau","widerlegt","nicht prüfbar"]},"ref_period":{"type":"string"},"known_at_speech":{"type":"string","enum":["ja","nein","unklar"]},"value":{"type":"string"},"sources":{"type":"array","items":{"type":"object","properties":{"title":{"type":"string"},"url":{"type":"string"},"publisher":{"type":"string"},"tier":{"type":"string","enum":["amtlich","wissenschaftlich","etablierte Medien","sonstige"]},"published":{"type":"string"},"read":{"type":"string","enum":["volltext","ausschnitt"]},"after_speech":{"type":"boolean"},"evidence_quote":{"type":"string"}},"required":["title","url","publisher","tier","published","read","after_speech","evidence_quote"]}},"checklist":{"type":"object","properties":{"source_period_ok":{"type":"string","enum":["ja","teilweise","nein"]},"claim_ambiguous":{"type":"boolean"},"derived":{"type":"boolean"},"independent_sources":{"type":"integer","minimum":0}},"required":["source_period_ok","claim_ambiguous","derived","independent_sources"]},"note":{"type":"string"},"confidence":{"type":"integer","minimum":0,"maximum":100},"confidence_reason":{"type":"string"}},"required":["id","verdict","ref_period","known_at_speech","value","sources","checklist","note","confidence","confidence_reason"]}}},"required":["results"]}"#;

/// (system prompt, schema) of a check prompt version. Extra versions are appended here.
pub fn check_prompt(version: i64) -> Result<(&'static str, &'static str)> {
    Ok(match version {
        2 => (CHECK_SYSTEM_V2, CHECK_SCHEMA_V2),
        3 => (CHECK_SYSTEM_V3, CHECK_SCHEMA_V3),
        4 => (CHECK_SYSTEM_V4, CHECK_SCHEMA_V4),
        // v5 = v4 prompt run with one claim per call (experiment id for the iteration log).
        5 => (CHECK_SYSTEM_V4, CHECK_SCHEMA_V4),
        // v6 = v4 + strict speech-date rule for sources; run with one claim per call.
        6 => (CHECK_SYSTEM_V6, CHECK_SCHEMA_V4),
        // v7 = v4 + later sources allowed only as marked context (after_speech); one claim per call.
        7 => (CHECK_SYSTEM_V7, CHECK_SCHEMA_V7),
        // v8 = exact replicate of v5 (v4 prompt, one claim per call) to measure run-to-run noise.
        8 => (CHECK_SYSTEM_V4, CHECK_SCHEMA_V4),
        // v9 = v7 + date rule (Sebi 2026-11-30): truth for the claim's reference period with the best
        // data available today (later sources allowed), plus "known_at_speech" (damals belegbar).
        9 => (CHECK_SYSTEM_V9, CHECK_SCHEMA_V9),
        v => anyhow::bail!("unknown check prompt version {v}"),
    })
}

pub(crate) const CHECK_TABLE: &str = "CREATE TABLE IF NOT EXISTS claim_check (
    claim_key TEXT NOT NULL, model TEXT NOT NULL, version INTEGER NOT NULL,
    verdict TEXT NOT NULL, value TEXT, sources TEXT NOT NULL, note TEXT,
    confidence INTEGER, confidence_reason TEXT,
    input_tokens INTEGER, output_tokens INTEGER, cost_equiv REAL, seconds REAL, turns INTEGER,
    created_at TEXT NOT NULL, raw TEXT, reused_from TEXT, PRIMARY KEY (claim_key, model, version)) WITHOUT ROWID;";

/// One `claude -p` call (tools WebSearch,WebFetch) for the given claims, which may be several of
/// the same speech: `(key "<speech_id>#<index>", speech, claim JSON)`. No DB access, so it can run
/// in worker threads; store the reply with `check_store`.
fn check_call(data_dir: &Path, model: &str, version: i64, items: &[(&str, &PilotSpeech, &Value)]) -> Result<crate::claudecli::CliReply> {
    let (system, schema) = check_prompt(version)?;
    let user: String = items
        .iter()
        .map(|(key, s, c)| {
            // v9 judges the claim for its reference period, so the extracted period is passed on.
            let period = if version >= 9 { format!("Bezugszeitraum: {}\n", c["ref_period"].as_str().unwrap_or("")) } else { String::new() };
            format!(
                "id: {key}\nDatum der Rede: {}\nRedner/in: {} ({}), Tagesordnungspunkt: {}\nZitat: {}\nBehauptung: {}\n{period}\n",
                s.date, s.speaker, s.party, if s.top_title.is_empty() { "—" } else { &s.top_title },
                c["q"].as_str().unwrap_or(""), c["c"].as_str().unwrap_or("")
            )
        })
        .collect();
    crate::claudecli::run(
        data_dir,
        &crate::claudecli::CliCall { model, system, user: &user, schema, tools: "WebSearch,WebFetch", timeout: std::time::Duration::from_secs(1800) },
    )
}

/// Store the results of a `check_call` for `keys` (usage split evenly); results for other ids in
/// the reply are ignored. Table `claim_check` must exist.
fn check_store(conn: &Connection, mname: &str, version: i64, keys: &[&str], r: &crate::claudecli::CliReply) -> Result<()> {
    let n = keys.len() as f64;
    for res in r.value["results"].as_array().cloned().unwrap_or_default() {
        let key = res["id"].as_str().unwrap_or("");
        if !keys.contains(&key) {
            continue;
        }
        println!("    {key}: {} ({} %)", res["verdict"].as_str().unwrap_or("?"), res["confidence"]);
        conn.execute(
            "INSERT OR REPLACE INTO claim_check (claim_key, model, version, verdict, value, sources, note, confidence,
                 confidence_reason, input_tokens, output_tokens, cost_equiv, seconds, turns, created_at, raw)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                key, mname, version, res["verdict"].as_str(), res["value"].as_str(), res["sources"].to_string(), res["note"].as_str(),
                res["confidence"].as_i64(), res["confidence_reason"].as_str(), (r.input_tokens as f64 / n) as i64, (r.output_tokens as f64 / n) as i64,
                r.cost_equiv / n, r.seconds / n, r.turns as i64, crate::fetch::now_iso(), res.to_string()
            ],
        )?;
    }
    Ok(())
}

fn check_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(CHECK_TABLE)?;
    let _ = conn.execute("ALTER TABLE claim_check ADD COLUMN raw TEXT", []);
    let _ = conn.execute("ALTER TABLE claim_check ADD COLUMN reused_from TEXT", []);
    Ok(())
}

/// Check one claim (key `<speech_id>#<index>` into the claims of the extraction run of `p`) with
/// one call. The reply goes to `claim_check` (model `claude-cli/<check_model>`, version
/// `p.check_version`). Errors of `claudecli::run` are returned unchanged. If the reply carries no
/// result for the key, nothing is stored (the claim stays pending).
#[allow(dead_code)] // used by the night runner (M3+)
pub fn check_job(conn: &Connection, data_dir: &Path, p: &Pipeline, speech: &PilotSpeech, claim_key: &str) -> Result<JobUsage> {
    check_tables(conn)?;
    let idx: usize = claim_key
        .rsplit_once('#')
        .and_then(|(_, i)| i.parse().ok())
        .with_context(|| format!("bad claim key {claim_key:?}"))?;
    let reply: String = conn
        .query_row(
            "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
            params![speech.id, p.ref_model(), p.ref_variant(), p.prompt_version],
            |r| r.get(0),
        )
        .optional()?
        .with_context(|| format!("no extraction for speech {}", speech.id))?;
    let v: Value = serde_json::from_str(&reply)?;
    let claim = v["claims"].get(idx).with_context(|| format!("claim {claim_key} not in the extraction"))?;
    if let Some(gate) = p.reuse_gate {
        crate::reuse::ensure_tables(conn)?;
        if let Some(donor) = crate::reuse::try_reuse(conn, p, gate, claim_key, claim, &speech.date)? {
            return Ok(JobUsage { model_ids: format!("reuse:{donor}"), ..JobUsage::default() });
        }
    }
    let r = check_call(data_dir, &p.check_model, p.check_version, &[(claim_key, speech, claim)])?;
    check_store(conn, &format!("claude-cli/{}", p.check_model), p.check_version, &[claim_key], &r)?;
    Ok(JobUsage::of(&r))
}

/// Tier C: `claude -p` with WebSearch/WebFetch drafts verdict suggestions (with sources ranked by
/// reputation and a self-critical confidence) for the claims of the reference run. `per_call`
/// claims of the same speech per call, `jobs` CLI processes in parallel; resumable. Results in
/// `claim_check`; shown in the review queue as AI suggestions, never as verdicts.
#[allow(clippy::too_many_arguments)]
pub fn check_cli(conn: &Connection, data_dir: &Path, model: &str, ref_model: &str, ref_variant: &str, set: &[PilotSpeech], version: i64, only_numeric: bool, limit: Option<usize>, per_call: usize, jobs: usize) -> Result<()> {
    check_tables(conn)?;
    check_prompt(version)?;
    let mname = format!("claude-cli/{model}");
    let by_id: std::collections::HashMap<String, PilotSpeech> = set.iter().map(|s| (s.id.clone(), s.clone())).collect();
    let mut st = conn.prepare("SELECT speech_id, reply FROM claim_pilot WHERE model = ?1 AND reasoning = ?2 AND prompt_version = ?3 ORDER BY speech_id")?;
    let rows: Vec<(String, String)> = st.query_map(params![ref_model, ref_variant, prompt_version()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut groups: Vec<Vec<(String, String, Value)>> = Vec::new();
    let mut total = 0;
    for (sid, reply) in rows {
        if !by_id.contains_key(&sid) {
            continue;
        }
        let v: Value = serde_json::from_str(&reply)?;
        let mut todo = Vec::new();
        for (k, c) in v["claims"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
            let key = format!("{sid}#{k}");
            let done: Option<i64> = conn
                .query_row("SELECT 1 FROM claim_check WHERE claim_key = ?1 AND model = ?2 AND version = ?3", params![key, mname, version], |r| r.get(0))
                .optional()?;
            if done.is_none() && (!only_numeric || c["num"] == true || c["t"] == "statistik") {
                todo.push((key, sid.clone(), c));
            }
        }
        for chunk in todo.chunks(per_call.max(1)) {
            if limit.is_some_and(|l| total >= l) {
                break;
            }
            total += chunk.len();
            groups.push(chunk.to_vec());
        }
    }
    eprintln!("claims check: {total} claims in {} calls, {jobs} parallel ({mname}, check v{version})", groups.len());
    let queue = std::sync::Mutex::new(groups.into_iter());
    let (tx, rx) = std::sync::mpsc::channel::<(Vec<(String, String, Value)>, Result<crate::claudecli::CliReply>)>();
    std::thread::scope(|scope| -> Result<()> {
        for _ in 0..jobs.max(1) {
            let (tx, queue, by_id) = (tx.clone(), &queue, &by_id);
            scope.spawn(move || loop {
                let Some(group) = queue.lock().unwrap().next() else { break };
                let items: Vec<(&str, &PilotSpeech, &Value)> = group.iter().map(|(key, sid, c)| (key.as_str(), &by_id[sid], c)).collect();
                let r = check_call(data_dir, model, version, &items);
                if tx.send((group, r)).is_err() {
                    break;
                }
            });
        }
        drop(tx);
        for (group, r) in rx {
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    if let Some(l) = crate::claudecli::limit_hit(&e) {
                        // Stop handing out work; calls already running still finish.
                        eprintln!("  {l} — stopping");
                        queue.lock().unwrap().by_ref().for_each(drop);
                    } else {
                        eprintln!("  call failed ({} claims, retried on the next run): {e:#}", group.len());
                    }
                    continue;
                }
            };
            eprintln!("  {} claims → {} in / {} out tokens, {} turns, {:.0} s, ≈ ${:.3} equivalent", group.len(), r.input_tokens, r.output_tokens, r.turns, r.seconds, r.cost_equiv);
            let keys: Vec<&str> = group.iter().map(|(k, _, _)| k.as_str()).collect();
            check_store(conn, &mname, version, &keys, &r)?;
        }
        Ok(())
    })?;
    // Summary of all checks so far.
    let mut st = conn.prepare("SELECT verdict, COUNT(*), AVG(confidence) FROM claim_check WHERE model = ?1 AND version = ?2 GROUP BY 1 ORDER BY 2 DESC")?;
    for row in st.query_map(params![mname, version], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<f64>>(2)?)))? {
        let (v, n, c) = row?;
        eprintln!("  {v:<14} {n:>4}  mean confidence {:.0} %", c.unwrap_or(0.0));
    }
    Ok(())
}

/// Drop repeated claims (same normalised quote, or same normalised claim text). Models at
/// temperature 0 occasionally loop and emit one claim many times.
pub fn dedupe(mut v: Value) -> Value {
    if let Some(arr) = v["claims"].as_array() {
        let mut seen = std::collections::HashSet::new();
        let kept: Vec<Value> = arr
            .iter()
            .filter(|c| {
                let q = norm(c["q"].as_str().unwrap_or(""));
                let t = norm(c["c"].as_str().unwrap_or(""));
                let new_q = q.is_empty() || seen.insert(format!("q:{q}"));
                let new_t = t.is_empty() || seen.insert(format!("c:{t}"));
                new_q && new_t
            })
            .cloned()
            .collect();
        v["claims"] = Value::Array(kept);
    }
    v
}

fn user_prompt(s: &PilotSpeech) -> String {
    user_prompt_v(s, prompt_version())
}

fn user_prompt_v(s: &PilotSpeech, version: i64) -> String {
    if version >= 3 {
        let body: String = numbered_sentences(&s.text).iter().enumerate().map(|(i, x)| format!("[{}] {x}\n", i + 1)).collect();
        return format!(
            "Rede im Deutschen Bundestag, {} ({}. Wahlperiode), {} ({}). Tagesordnungspunkt: {}\n\n{body}",
            s.date, s.wahlperiode, s.speaker, s.party, if s.top_title.is_empty() { "—" } else { &s.top_title }
        );
    }
    format!(
        "Rede im Deutschen Bundestag, {} ({}. Wahlperiode), {} ({}). Tagesordnungspunkt: {}\n\n{}",
        s.date, s.wahlperiode, s.speaker, s.party, if s.top_title.is_empty() { "—" } else { &s.top_title }, s.text
    )
}

/// Run the pilot for speeches not yet done with this model / reasoning setting.
pub fn run(conn: &Connection, client: &mut Client, model: &str, reasoning: &str, limit: Option<usize>, set: &[PilotSpeech]) -> Result<usize> {
    conn.execute_batch(SCHEMA)?;
    let mut done = 0;
    for s in set.iter().cloned() {
        if limit.is_some_and(|l| done >= l) {
            break;
        }
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND prompt_version = ?3 AND reasoning = ?4",
                params![s.id, model, prompt_version(), reasoning],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            continue;
        }
        let r = client.chat(model, system_prompt(), &user_prompt(&s))?;
        let raw = extract_json(&r.content).with_context(|| format!("speech {}", s.id))?;
        let v = dedupe(if prompt_version() >= 3 { expand_v3(&s.text, &raw["claims"]) } else { raw });
        let n = v["claims"].as_array().map_or(0, Vec::len);
        eprintln!(
            "  {} WP {} {:<22} {:>5} words → {:>2} claims | {} in / {} out ({} reasoning) | {:.1} s | ${}",
            s.id, s.wahlperiode, s.party, s.words, n, r.prompt_tokens, r.completion_tokens, r.reasoning_tokens, r.seconds,
            r.cost.map_or("?".into(), |c| format!("{c:.5}"))
        );
        conn.execute(
            "INSERT INTO claim_pilot VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                s.id, model, prompt_version(), reasoning, s.words, r.prompt_tokens as i64, r.completion_tokens as i64,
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
        .query_map(params![model, prompt_version(), reasoning], |r| {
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
    // Only the fixed pilot speeches, so all models / settings are compared on the same texts.
    let rows: Vec<_> = rows.into_iter().filter(|r| by_id.contains_key(r.0.as_str())).collect();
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

    println!("\nclaim-extraction pilot — {model}, reasoning {reasoning}, prompt v{}", prompt_version());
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
        "model": model, "reasoning": reasoning, "prompt_version": prompt_version(), "system_prompt": system_prompt(),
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

/// Tier C suggestion for a claim (from `claims check`), if any.
fn suggestion(conn: &Connection, key: &str) -> Option<Value> {
    conn.query_row(
        "SELECT model, verdict, value, sources, note, confidence, confidence_reason, version FROM claim_check
         WHERE claim_key = ?1 ORDER BY version DESC, created_at DESC LIMIT 1",
        [key],
        |r| {
            let sources: String = r.get(3)?;
            Ok(json!({"model": r.get::<_, String>(0)?, "verdict": r.get::<_, String>(1)?, "value": r.get::<_, Option<String>>(2)?,
                      "sources": serde_json::from_str::<Value>(&sources).unwrap_or(Value::Null), "note": r.get::<_, Option<String>>(4)?,
                      "confidence": r.get::<_, Option<i64>>(5)?, "confidence_reason": r.get::<_, Option<String>>(6)?, "version": r.get::<_, i64>(7)?}))
        },
    )
    .ok()
}

/// Claim keys ("speech#idx") of the reference extraction run for a speech set.
pub fn claim_keys(conn: &Connection, ref_model: &str, ref_variant: &str, set: &[PilotSpeech], only_numeric: bool) -> Result<std::collections::HashSet<String>> {
    let mut out = std::collections::HashSet::new();
    for sp in set {
        let reply: Option<String> = conn
            .query_row(
                "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
                params![sp.id, ref_model, ref_variant, prompt_version()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(reply) = reply else { continue };
        let v: Value = serde_json::from_str(&reply)?;
        for (k, c) in v["claims"].as_array().cloned().unwrap_or_default().iter().enumerate() {
            if !only_numeric || c["num"] == true || c["t"] == "statistik" {
                out.insert(format!("{}#{k}", sp.id));
            }
        }
    }
    Ok(out)
}

/// Alpha page data (`factcheck_alpha.json`): every checked claim of the speech set with the AI
/// verdict, model / rubric / audited confidence and audit result, grouped by party, newest first.
/// `gate`: minimum audited confidence for a claim to be shown by default (plus audited evidence
/// and a verdict other than "nicht prüfbar", and a passed faithfulness check) — the same rule for every party.
pub fn alpha_json(conn: &Connection, cli_model: &str, ref_model: &str, ref_variant: &str, set: &[PilotSpeech], version: i64, gate: i64) -> Result<Value> {
    let mname = format!("claude-cli/{cli_model}");
    crate::review::ensure_table(conn)?;
    let mut parties: std::collections::BTreeMap<String, Vec<Value>> = Default::default();
    for sp in set {
        let reply: Option<String> = conn
            .query_row(
                "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
                params![sp.id, ref_model, ref_variant, prompt_version()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(reply) = reply else { continue };
        let v: Value = serde_json::from_str(&reply)?;
        for (k, c) in v["claims"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
            let key = format!("{}#{k}", sp.id);
            let row = conn
                .query_row(
                    "SELECT k.verdict, k.value, k.sources, k.note, k.confidence, k.confidence_reason, a.rubric_conf, a.audited_conf, a.evidence_ok, k.created_at,
                            COALESCE(k.raw, '')
                     FROM claim_check k JOIN claim_audit a USING (claim_key, model, version)
                     WHERE k.claim_key = ?1 AND k.model = ?2 AND k.version = ?3",
                    params![key, mname, version],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?,
                            r.get::<_, Option<i64>>(4)?, r.get::<_, Option<String>>(5)?, r.get::<_, Option<i64>>(6)?, r.get::<_, i64>(7)?,
                            r.get::<_, bool>(8)?, r.get::<_, String>(9)?, r.get::<_, String>(10)?,
                        ))
                    },
                )
                .optional()?;
            let Some((ai_verdict, value, sources, ai_note, conf, reason, rubric, audited, evidence, checked_at, raw)) = row else { continue };
            let raw: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            // Human review (admin page, claim_review): bad extractions are never shown; a correction
            // replaces the verdict and keeps the AI suggestion; a confirmation keeps the AI verdict.
            let rev = crate::review::for_alpha(conn, &key, &mname, version);
            let action = rev.as_ref().and_then(|r| r["action"].as_str()).unwrap_or("").to_string();
            if action == "bad_extraction" {
                continue;
            }
            let rtext = |f: &str| rev.as_ref().and_then(|r| r[f].as_str()).map(str::to_string);
            let (state, verdict, note) = match action.as_str() {
                "confirm" => ("confirmed", ai_verdict.clone(), ai_note.clone()),
                "correct" => ("corrected", rtext("verdict").unwrap_or_else(|| ai_verdict.clone()), rtext("note")),
                "not_checkable" => ("not_checkable", "nicht prüfbar".to_string(), rtext("note").or_else(|| ai_note.clone())),
                _ => ("unconfirmed", ai_verdict.clone(), ai_note.clone()),
            };
            let human = state != "unconfirmed";
            // Shown only if the extracted claim faithfully states something the speaker asserted
            // (faithfulness check) — otherwise the verdict would be about the extractor's words.
            // A human confirmation or correction replaces the automatic gates.
            let fa = faith(conn, &key, ref_model, ref_variant);
            let faithful = matches!(&fa, Some((true, f, _, _)) if f == "ja");
            let gate_ok = ai_verdict != "nicht prüfbar" && evidence && audited >= gate && faithful;
            let shown = matches!(state, "confirmed" | "corrected") || (state == "unconfirmed" && gate_ok);
            let ai_suggestion = matches!(state, "corrected" | "not_checkable").then(|| {
                json!({"verdict": ai_verdict, "value": value, "note": ai_note, "confidence": conf, "audited": audited})
            });
            parties.entry(sp.party.clone()).or_default().push(json!({
                "key": key, "speech": sp.id, "speaker": sp.speaker, "party": sp.party, "date": sp.date, "wp": sp.wahlperiode,
                "session": sp.session, "top": sp.top_title, "bloc": crate::interactions::bloc_on(&sp.party, &sp.date),
                "q": c["q"], "c": c["c"], "t": c["t"],
                "verdict": verdict, "value": value, "sources": serde_json::from_str::<Value>(&sources).unwrap_or(Value::Null),
                "note": note, "confidence": conf, "confidence_reason": reason, "rubric": rubric, "audited": audited,
                "evidence": evidence, "shown": shown, "checked_at": checked_at,
                "known_at_speech": raw["known_at_speech"], "ref_period": raw["ref_period"],
                "human": human, "review": {"state": state, "reviewed_at": rtext("reviewed_at"), "source_url": rtext("source_url")},
                "ai_suggestion": ai_suggestion,
                "faith": fa.map(|(a, f, r, c)| json!({"asserted": a, "faithful": f, "reason": r, "corrected": c})),
            }));
        }
    }
    let mut out = Vec::new();
    for (party, mut items) in parties {
        // Human-reviewed claims first, then newest, then audited confidence.
        items.sort_by(|a, b| (b["human"] == true).cmp(&(a["human"] == true)).then(b["date"].as_str().cmp(&a["date"].as_str())).then(b["audited"].as_i64().cmp(&a["audited"].as_i64())));
        let n = items.len();
        let shown = items.iter().filter(|i| i["shown"] == true).count();
        let unconfirmed = items.iter().filter(|i| i["shown"] == true && i["human"] == false).count();
        out.push(json!({"party": party, "checked": n, "shown": shown, "unconfirmed": unconfirmed, "claims": items}));
    }
    let tot = |f: &str| out.iter().map(|p| p[f].as_i64().unwrap_or(0)).sum::<i64>();
    let (shown, unconfirmed) = (tot("shown"), tot("unconfirmed"));
    Ok(json!({
        "shown": shown, "unconfirmed": unconfirmed, "model": mname, "extract_model": format!("{ref_model} ({ref_variant})"), "check_version": version, "gate": gate,
        "generated": crate::fetch::now_iso(), "parties": out,
    }))
}

/// Write the gold set for human labelling: `<dir>/gold_sentences.csv` (one row per sentence) and
/// `<dir>/label.html` (offline labelling page; blind: no speaker or party shown).
pub fn gold_export(conn: &Connection, dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(dir)?;
    let set = gold(conn)?;
    let mut w = csv::Writer::from_path(dir.join("gold_sentences.csv"))?;
    w.write_record(["speech_id", "sent_no", "wahlperiode", "party", "speaker", "date", "sentence", "checkable", "type", "note"])?;
    let mut speeches = Vec::new();
    let (mut n_sent, mut n_words) = (0usize, 0i64);
    for (i, sp) in set.iter().enumerate() {
        let sents: Vec<String> = crate::text::sentences(&sp.text).into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        for (k, t) in sents.iter().enumerate() {
            w.write_record([sp.id.as_str(), &k.to_string(), &sp.wahlperiode.to_string(), &sp.party, &sp.speaker, &sp.date, t, "", "", ""])?;
        }
        n_sent += sents.len();
        n_words += sp.words;
        speeches.push(json!({"n": i + 1, "id": sp.id, "date": sp.date, "wp": sp.wahlperiode, "top": sp.top_title, "words": sp.words, "sentences": sents}));
    }
    w.flush()?;
    let html = GOLD_HTML.replace("__DATA__", &serde_json::to_string(&speeches)?.replace("</", "<\\/"));
    std::fs::write(dir.join("label.html"), html)?;
    eprintln!("gold set: {} speeches, {n_words} words, {n_sent} sentences → {}", set.len(), dir.display());
    Ok(set.len())
}

const GOLD_HTML: &str = r#"<!doctype html>
<html lang="de"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Goldstandard Faktencheck</title>
<style>
:root{--bg:#fff;--ink:#191919;--ink2:#666;--line:#e5e5e5;--hl:#fff3c4;--acc:#1757ac}
@media (prefers-color-scheme:dark){:root{--bg:#161616;--ink:#eee;--ink2:#9c9c9c;--line:#303030;--hl:#4a3f12;--acc:#6aabf1}}
body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.55 system-ui,sans-serif}
.wrap{max-width:860px;margin:0 auto;padding:16px}
header{position:sticky;top:0;background:var(--bg);border-bottom:1px solid var(--line);z-index:2}
header .wrap{display:flex;flex-wrap:wrap;gap:8px 16px;align-items:center;padding:10px 16px}
button,select{font:inherit;font-size:14px;border:1px solid var(--line);background:var(--bg);color:var(--ink);border-radius:6px;padding:5px 10px;cursor:pointer}
button.primary{background:var(--ink);color:var(--bg)}
.speech{border-top:2px solid var(--line);margin-top:28px;padding-top:12px}
.meta{color:var(--ink2);font-size:14px}
.s{display:flex;gap:10px;padding:5px 6px;border-radius:6px;align-items:flex-start}
.s.on{background:var(--hl)}
.s input{margin-top:6px;transform:scale(1.2)}
.s .t{flex:1}
.s select{font-size:12.5px;padding:2px 4px}
details{background:color-mix(in srgb,var(--line) 40%,transparent);border-radius:8px;padding:10px 14px;margin:14px 0}
.prog{color:var(--ink2);font-size:14px}
</style></head><body>
<header><div class="wrap"><b>Goldstandard: prüfbare Behauptungen</b><span class="prog" id="prog"></span>
<button id="prev">◀</button><select id="jump"></select><button id="next">▶</button>
<button class="primary" id="export">CSV exportieren</button></div></header>
<div class="wrap">
<details open><summary><b>Anleitung</b> (bitte einmal lesen)</summary>
<p>Markiere jeden Satz, der mindestens eine <b>prüfbare Tatsachenbehauptung</b> enthält: etwas über Vergangenheit oder Gegenwart, das sich an einer Quelle prüfen lässt – eine Zahl oder Statistik, ein historisches Ereignis, was ein Gesetz, Urteil, Antrag oder Dokument sagt, was eine Person oder Institution gesagt oder getan hat, ein Vergleich.</p>
<p><b>Nicht markieren:</b> Meinungen und Wertungen, Forderungen, Pläne, Absichten und Versprechen („wir werden …“), Prognosen, reine Ursachenbehauptungen („dank unserer Politik …“ – eine Zahl im selben Satz zählt aber), persönliche Erlebnisse („als ich gestern …“), rhetorische Fragen, Dank, Anrede, Verfahren.</p>
<p>Beschreibungen eines Antrags oder Gesetzentwurfs zählen (Art „rechtlich“). Die Art ist optional. Name und Fraktion der Redenden sind bewusst ausgeblendet, damit die Markierung nicht von Erwartungen beeinflusst wird.</p>
<p>Alles wird automatisch in diesem Browser gespeichert. Zum Schluss „CSV exportieren“ und die Datei als <code>data/gold/gold_labels.csv</code> ablegen.</p></details>
<div id="view"></div>
<p><button id="next2">Nächste Rede ▶</button></p>
</div>
<script>
const DATA = __DATA__;
const KEY = 'btvocab-gold-v1';
let S = {}; try { S = JSON.parse(localStorage.getItem(KEY) || '{}'); } catch (e) {}
const save = () => { try { localStorage.setItem(KEY, JSON.stringify(S)); } catch (e) {} };
const TYPES = ['', 'statistik', 'historisch', 'rechtlich', 'zitat', 'ereignis', 'vergleich'];
let cur = +(new URLSearchParams(location.hash.slice(1)).get('r') || 1);
const el = (t, a = {}, ...k) => { const e = document.createElement(t); for (const x in a) { if (x === 'text') e.textContent = a[x]; else if (x.startsWith('on')) e.addEventListener(x.slice(2), a[x]); else if (a[x] !== false && a[x] != null) e.setAttribute(x, a[x] === true ? '' : a[x]); } e.append(...k.filter(Boolean)); return e; };
function prog() {
  const done = DATA.filter((d) => S[d.id + '#done']).length;
  const marked = Object.keys(S).filter((k) => /#\d+$/.test(k) && S[k] && S[k].c).length;
  document.getElementById('prog').textContent = `Rede ${cur}/${DATA.length} · ${done} abgeschlossen · ${marked} Sätze markiert`;
}
function render() {
  const d = DATA[cur - 1]; location.hash = 'r=' + cur;
  const v = document.getElementById('view'); v.replaceChildren();
  v.append(el('div', { class: 'speech' }, el('h2', { text: `Rede ${d.n}` }), el('p', { class: 'meta', text: `${d.date} · ${d.wp}. Wahlperiode · ${d.words} Wörter · ${d.top || '–'}` })));
  d.sentences.forEach((t, i) => {
    const k = d.id + '#' + i, st = S[k] || {};
    const row = el('div', { class: 's' + (st.c ? ' on' : '') });
    const cb = el('input', { type: 'checkbox', checked: !!st.c, onchange: () => { S[k] = { ...(S[k] || {}), c: cb.checked }; row.classList.toggle('on', cb.checked); save(); prog(); } });
    const sel = el('select', { onchange: () => { S[k] = { ...(S[k] || {}), t: sel.value }; save(); } }, ...TYPES.map((x) => el('option', { value: x, text: x || 'Art …' })));
    sel.value = st.t || '';
    row.append(cb, el('span', { class: 't', text: t }), sel);
    v.append(row);
  });
  const done = el('label', {}, el('input', { type: 'checkbox', checked: !!S[d.id + '#done'], onchange: (e) => { S[d.id + '#done'] = e.target.checked; save(); prog(); } }), ' Diese Rede ist fertig markiert');
  v.append(el('p', {}, done));
  document.getElementById('jump').value = cur; prog(); scrollTo(0, 0);
}
const jump = document.getElementById('jump');
DATA.forEach((d) => jump.append(el('option', { value: d.n, text: `Rede ${d.n}` })));
jump.onchange = () => { cur = +jump.value; render(); };
const go = (x) => { cur = Math.min(DATA.length, Math.max(1, cur + x)); render(); };
document.getElementById('prev').onclick = () => go(-1);
document.getElementById('next').onclick = () => go(1);
document.getElementById('next2').onclick = () => go(1);
document.getElementById('export').onclick = () => {
  const rows = [['speech_id', 'sent_no', 'checkable', 'type', 'speech_done']];
  for (const d of DATA) d.sentences.forEach((_, i) => { const st = S[d.id + '#' + i] || {}; rows.push([d.id, i, st.c ? 1 : 0, st.t || '', S[d.id + '#done'] ? 1 : 0]); });
  const csv = rows.map((r) => r.map((x) => `"${String(x).replace(/"/g, '""')}"`).join(',')).join('\n');
  const a = el('a', { href: URL.createObjectURL(new Blob([csv], { type: 'text/csv' })), download: 'gold_labels.csv' });
  document.body.append(a); a.click(); a.remove();
};
render();
</script></body></html>"#;

/// Compare model extractions on the gold set with the human labels (sentence level): a sentence
/// counts as predicted if a claim quote lies in it. Only speeches marked "fertig" are used.
pub fn gold_eval(conn: &Connection, labels: &Path) -> Result<()> {
    let set = gold(conn)?;
    let mut rdr = csv::Reader::from_path(labels)?;
    let mut lab: std::collections::HashMap<(String, usize), bool> = Default::default();
    let mut done: std::collections::HashSet<String> = Default::default();
    for r in rdr.records() {
        let r = r?;
        lab.insert((r[0].to_string(), r[1].parse()?), &r[2] == "1");
        if &r[4] == "1" {
            done.insert(r[0].to_string());
        }
    }
    anyhow::ensure!(!done.is_empty(), "no speech marked as finished in {}", labels.display());
    let speeches: Vec<&PilotSpeech> = set.iter().filter(|s| done.contains(&s.id)).collect();
    let mut st = conn.prepare("SELECT DISTINCT model, reasoning, prompt_version FROM claim_pilot WHERE speech_id = ?1")?;
    let mut runs: std::collections::BTreeSet<(String, String, i64)> = Default::default();
    for sp in &speeches {
        for r in st.query_map([&sp.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))? {
            runs.insert(r?);
        }
    }
    println!("gold evaluation: {} finished speeches, {} labelled sentences ({} checkable)", speeches.len(),
        lab.iter().filter(|((id, _), _)| done.contains(id)).count(), lab.iter().filter(|((id, _), c)| done.contains(id) && **c).count());
    for (model, variant, pv) in runs {
        let (mut tp, mut fp, mut fneg, mut covered) = (0, 0, 0, 0);
        for sp in &speeches {
            let reply: Option<String> = conn
                .query_row("SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
                    params![sp.id, model, variant, pv], |r| r.get(0))
                .optional()?;
            let Some(reply) = reply else { continue };
            covered += 1;
            let sents: Vec<String> = crate::text::sentences(&sp.text).into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            let ns: Vec<String> = sents.iter().map(|x| norm(x)).collect();
            let mut pred = vec![false; sents.len()];
            let v: Value = serde_json::from_str(&reply)?;
            for c in v["claims"].as_array().cloned().unwrap_or_default() {
                // v3 claims carry exact (1-based) sentence numbers — same splitting as the labels.
                if let Some(ns) = c["s"].as_array() {
                    for n in ns.iter().filter_map(|n| n.as_u64()) {
                        if (1..=pred.len() as u64).contains(&n) {
                            pred[n as usize - 1] = true;
                        }
                    }
                    continue;
                }
                let q = norm(c["q"].as_str().unwrap_or(""));
                if q.is_empty() {
                    continue;
                }
                // sentence containing the quote, else the one sharing most quote words
                let words: Vec<&str> = q.split(' ').filter(|w| w.len() > 3).collect();
                let best = ns.iter().enumerate().map(|(i, s)| {
                    let score = if s.contains(&q) || q.contains(s.as_str()) { 1.0 } else { words.iter().filter(|w| s.contains(**w)).count() as f64 / words.len().max(1) as f64 };
                    (i, score)
                }).max_by(|a, b| a.1.total_cmp(&b.1));
                if let Some((i, sc)) = best && sc >= 0.6 {
                    pred[i] = true;
                }
            }
            for (i, p) in pred.iter().enumerate() {
                let truth = lab.get(&(sp.id.clone(), i)).copied().unwrap_or(false);
                match (p, truth) {
                    (true, true) => tp += 1,
                    (true, false) => fp += 1,
                    (false, true) => fneg += 1,
                    _ => {}
                }
            }
        }
        let prec = tp as f64 / (tp + fp).max(1) as f64;
        let rec = tp as f64 / (tp + fneg).max(1) as f64;
        let f1 = if prec + rec > 0.0 { 2.0 * prec * rec / (prec + rec) } else { 0.0 };
        println!("  {model:<28} {variant:<8} prompt v{pv}: {covered:>2} speeches  precision {:.0} %  recall {:.0} %  F1 {:.2}", 100.0 * prec, 100.0 * rec, f1);
    }
    Ok(())
}

/// All measured (model, variant) runs of the current prompt version.
/// Model / setting runs with results on the fixed pilot sample (runs on other speech sets,
/// e.g. `--set gold`, cannot be compared by `estimate`).
pub fn runs(conn: &Connection) -> Result<Vec<(String, String)>> {
    conn.execute_batch(SCHEMA)?;
    let pilot: std::collections::HashSet<String> = sample(conn)?.into_iter().map(|s| s.id).collect();
    let mut st = conn.prepare("SELECT model, reasoning, speech_id FROM claim_pilot WHERE prompt_version = ?1 ORDER BY 1, 2")?;
    let mut out: Vec<(String, String)> = Vec::new();
    for row in st.query_map([prompt_version()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))? {
        let (m, r, id) = row?;
        if pilot.contains(&id) && out.last() != Some(&(m.clone(), r.clone())) {
            out.push((m, r));
        }
    }
    Ok(out)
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
    fn dedupe_drops_repeats() {
        let v = json!({"claims": [{"q": "A b c", "c": "x"}, {"q": "a  b c!", "c": "y"}, {"q": "d", "c": "X"}, {"q": "e", "c": "z"}]});
        let d = dedupe(v);
        assert_eq!(d["claims"].as_array().unwrap().len(), 2);
    }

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

    #[test]
    fn check_v9_date_rule_fields() {
        let (sys, schema) = check_prompt(9).unwrap();
        assert!(sys.contains("best data available TODAY") && sys.contains("known_at_speech"));
        let v: Value = serde_json::from_str(schema).unwrap();
        let req = &v["properties"]["results"]["items"]["required"];
        assert!(req.as_array().unwrap().iter().any(|x| x == "known_at_speech"), "{req}");
        assert!(req.as_array().unwrap().iter().any(|x| x == "ref_period"), "{req}");
        // all versions' schemas are valid JSON
        for ver in 2..=9 {
            serde_json::from_str::<Value>(check_prompt(ver).unwrap().1).unwrap();
        }
    }

    #[test]
    fn v3_numbering_and_expansion() {
        let text = "Die Inflation lag 2024 bei 2,2 Prozent. Das ist gut! Wir haben 3. Oktober gefeiert.";
        assert_eq!(numbered_sentences(text).len(), 3);
        let sp = PilotSpeech {
            id: "x".into(), wahlperiode: 21, party: "SPD".into(), speaker: "A".into(), date: "2025-01-01".into(),
            session: 1, top_title: String::new(), words: 15, text: text.into(),
        };
        let u = user_prompt_v(&sp, 3);
        assert!(u.contains("[1] Die Inflation lag 2024 bei 2,2 Prozent.\n[2] Das ist gut!\n[3] Wir haben"), "{u}");
        assert!(!user_prompt_v(&sp, 2).contains("[1]"));
        let claims = serde_json::json!([
            {"s": [1], "c": "Die Inflationsrate in Deutschland lag 2024 bei 2,2 %.", "t": "statistik", "p": "2024"},
            {"s": [9], "c": "kaputt", "t": "ereignis", "p": ""},
            {"s": [3, 1, 3], "c": "Am Feiertag wurde gefeiert.", "t": "ereignis", "p": ""},
            {"s": [], "c": "leer", "t": "ereignis", "p": ""}
        ]);
        let v = expand_v3(text, &claims);
        let a = v["claims"].as_array().unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["q"], "Die Inflation lag 2024 bei 2,2 Prozent.");
        assert_eq!((a[0]["num"].as_bool(), a[0]["ref_period"].as_str()), (Some(true), Some("2024")));
        assert_eq!(a[1]["q"], "Die Inflation lag 2024 bei 2,2 Prozent. Wir haben 3. Oktober gefeiert.");
        assert_eq!(a[1]["s"], serde_json::json!([1, 3]));
        assert_eq!(a[1]["num"], false);
    }

    // --- per-job functions with a fake `claude` binary ----------------------------------------

    use crate::claudecli::tests::ENV_LOCK as ENV;

    /// Run `f` with BTVOCAB_CLAUDE_BIN = the fake CLI printing `output` (or `raw`) and a temp data dir.
    fn with_fake<T>(output: &str, raw: &str, f: impl FnOnce(&Path) -> T) -> T {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let bin = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude-claims.sh");
        // SAFETY: serialised by ENV; no other test touches these variables.
        unsafe {
            std::env::set_var("BTVOCAB_CLAUDE_BIN", bin);
            std::env::set_var("FAKE_OUTPUT", output);
            std::env::set_var("FAKE_RAW", raw);
        }
        let dir = std::env::temp_dir().join(format!("btvocab-claims-test-{}-{}", std::process::id(), crate::fetch::now_iso().replace([':', '.'], "-")));
        let r = f(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        r
    }

    fn pipeline() -> Pipeline {
        Pipeline { extract_model: "haiku".into(), batch: 5, prompt_version: 2, faith_model: "haiku".into(), check_model: "sonnet".into(), check_version: 7, reuse_gate: None }
    }

    fn speech(id: &str, words: i64) -> PilotSpeech {
        PilotSpeech {
            id: id.into(), wahlperiode: 21, party: "SPD".into(), speaker: "A B".into(), date: "2025-06-01".into(),
            session: 5, top_title: "Haushalt".into(), words, text: "Text der Rede.".into(),
        }
    }

    const TWO_CLAIMS: &str = r#"{"speeches":[{"id":"s1","claims":[{"q":"a","c":"x","t":"statistik","num":true,"src":""},{"q":"b","c":"y","t":"ereignis","num":false,"src":""}]}]}"#;
    const LIMIT: &str = r#"{"type":"result","subtype":"success","is_error":true,"result":"You've hit your 5-hour limit · resets 11:10am (UTC)"}"#;

    fn set_fake_output(out: &str) {
        // SAFETY: only called inside `with_fake`, which holds ENV.
        unsafe { std::env::set_var("FAKE_OUTPUT", out) };
    }

    fn extract_s1(conn: &Connection, dir: &Path) {
        let (u, ids) = extract_job(conn, dir, &pipeline(), &[speech("s1", 100)]).unwrap();
        assert_eq!(u.calls, 1);
        assert_eq!(ids, vec!["s1"]);
    }

    #[test]
    fn extract_job_stores_batch_variant_and_skips_missing() {
        with_fake(TWO_CLAIMS, "", |dir| {
            let conn = Connection::open_in_memory().unwrap();
            let (u, ids) = extract_job(&conn, dir, &pipeline(), &[speech("s1", 100), speech("s2", 300)]).unwrap();
            assert_eq!(ids, vec!["s1"]);
            assert_eq!((u.calls, u.model_ids.as_str()), (1, "m"));
            assert!((u.cost_equiv - 0.01).abs() < 1e-9 && u.input_tokens == 10 && u.output_tokens == 5);
            let rows: Vec<(String, String, i64, String)> = conn
                .prepare("SELECT speech_id, model, prompt_version, reasoning FROM claim_pilot").unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            assert_eq!(rows, vec![("s1".to_string(), "claude-cli/haiku".to_string(), 2, "batch5".to_string())]);
            let reply: String = conn.query_row("SELECT reply FROM claim_pilot", [], |r| r.get(0)).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&reply).unwrap()["claims"].as_array().unwrap().len(), 2);
        });
    }

    #[test]
    fn faith_job_writes_rows_once() {
        with_fake(TWO_CLAIMS, "", |dir| {
            let conn = Connection::open_in_memory().unwrap();
            extract_s1(&conn, dir);
            set_fake_output(r#"{"claims":[{"i":0,"asserted":true,"faithful":"ja","reason":"r","corrected":""},{"i":1,"asserted":false,"faithful":"nein","reason":"r2","corrected":"c"}]}"#);
            let u = faith_job(&conn, dir, &pipeline(), &speech("s1", 100)).unwrap();
            assert_eq!(u.calls, 1);
            let rows: Vec<(String, String, String, i64, String, bool, String)> = conn
                .prepare("SELECT claim_key, ref_model, ref_variant, prompt_version, model, asserted, faithful FROM claim_faith ORDER BY claim_key").unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            let m = |k: &str, a: bool, f: &str| (k.to_string(), "claude-cli/haiku".to_string(), "batch5".to_string(), 2, "claude-cli/haiku".to_string(), a, f.to_string());
            assert_eq!(rows, vec![m("s1#0", true, "ja"), m("s1#1", false, "nein")]);
            // Everything judged: no second call.
            assert_eq!(faith_job(&conn, dir, &pipeline(), &speech("s1", 100)).unwrap().calls, 0);
        });
    }

    #[test]
    fn check_job_writes_one_row() {
        with_fake(TWO_CLAIMS, "", |dir| {
            let conn = Connection::open_in_memory().unwrap();
            extract_s1(&conn, dir);
            set_fake_output(r#"{"results":[{"id":"s1#1","verdict":"bestätigt","value":"v","sources":[],"note":"n","confidence":80,"confidence_reason":"r"}]}"#);
            let u = check_job(&conn, dir, &pipeline(), &speech("s1", 100), "s1#1").unwrap();
            assert_eq!((u.calls, u.model_ids.as_str()), (1, "m"));
            let rows: Vec<(String, String, i64, String, i64, Option<String>)> = conn
                .prepare("SELECT claim_key, model, version, verdict, confidence, raw FROM claim_check").unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, "s1#1");
            assert_eq!((rows[0].1.as_str(), rows[0].2, rows[0].3.as_str(), rows[0].4), ("claude-cli/sonnet", 7, "bestätigt", 80));
            assert!(rows[0].5.is_some());
            // Out-of-range index is an error, not a call.
            assert!(check_job(&conn, dir, &pipeline(), &speech("s1", 100), "s1#9").is_err());
        });
    }

    #[test]
    fn limit_hit_propagates_from_all_jobs() {
        with_fake(TWO_CLAIMS, "", |dir| {
            let conn = Connection::open_in_memory().unwrap();
            extract_s1(&conn, dir);
            // SAFETY: inside `with_fake`, which holds ENV.
            unsafe { std::env::set_var("FAKE_RAW", LIMIT) };
            let p = pipeline();
            let s = speech("s1", 100);
            let e = check_job(&conn, dir, &p, &s, "s1#0").unwrap_err();
            assert_eq!(crate::claudecli::limit_hit(&e).unwrap().reset.as_deref(), Some("11:10am (UTC)"));
            assert!(crate::claudecli::limit_hit(&faith_job(&conn, dir, &p, &s).unwrap_err()).is_some());
            assert!(crate::claudecli::limit_hit(&extract_job(&conn, dir, &p, &[speech("s9", 10)]).unwrap_err()).is_some());
            let n: i64 = conn.query_row("SELECT COUNT(*) FROM claim_check", [], |r| r.get(0)).unwrap();
            assert_eq!(n, 0);
        });
    }
}

// --- Faithfulness gate: does the extracted claim say what the speaker asserted? ---------------

pub(crate) const FAITH_TABLE: &str = "CREATE TABLE IF NOT EXISTS claim_faith (
    claim_key TEXT NOT NULL, ref_model TEXT NOT NULL, ref_variant TEXT NOT NULL, prompt_version INTEGER NOT NULL,
    model TEXT NOT NULL, asserted INTEGER NOT NULL, faithful TEXT NOT NULL, reason TEXT, corrected TEXT,
    created_at TEXT NOT NULL, PRIMARY KEY (claim_key, ref_model, ref_variant, prompt_version, model)) WITHOUT ROWID;";

const FAITH_SYSTEM: &str = "Du prüfst Behauptungen, die ein anderes Modell aus einer Bundestagsrede extrahiert hat. \
Du prüfst NICHT, ob die Behauptung wahr ist, sondern nur, ob sie die Rede korrekt wiedergibt. \
Du bekommst die vollständige Rede und eine nummerierte Liste (Zitat q, extrahierte Behauptung c). Für jede Behauptung:\n\
- asserted: true nur, wenn die Rednerin/der Redner den Inhalt selbst als Tatsache behauptet. false bei Fragen \
(auch rhetorischen), Forderungen, Ironie, Hypothesen, Wiedergabe der Position anderer, Zwischenrufen.\n\
- faithful: \"ja\" wenn c genau das sagt, was im Kontext der Rede gemeint ist; \"teilweise\" wenn c zuspitzt, \
verallgemeinert oder Details ergänzt, die nicht aus der Rede folgen (z. B. ein Datum, eine Zahl, ein Ereignis, \
das so nicht gesagt wurde); \"nein\" wenn c etwas anderes oder das Gegenteil behauptet. Ergänzungen, die eindeutig \
aus dem Kontext folgen (z. B. 'gestern' = Tag vor der Rede), sind erlaubt. Ebenfalls \"teilweise\": c lässt eine \
Abgrenzung weg, die die Rede für diese Zahl oder Aussage macht (Definition, Bereich, Zeitraum, Bezugsgröße, \
Einschränkung wie 'von der frühen Bildung bis zur Weiterbildung'), sodass ein Prüfer c anders verstehen und mit \
einer anders abgegrenzten Statistik vergleichen würde. Ebenso \"teilweise\", wenn c nicht für sich allein \
verständlich ist (unaufgelöste Verweise wie 'entsprechende', 'diese', 'davon', 'dort').\n\
- reason: ein Satz Begründung. corrected: die korrekte Wiedergabe der Aussage (leer, wenn faithful = ja oder asserted = false).\n\
Sei streng: im Zweifel \"teilweise\". Gib jede Nummer genau einmal zurück.";

const FAITH_SCHEMA: &str = r#"{"type":"object","properties":{"claims":{"type":"array","items":{"type":"object","properties":{"i":{"type":"integer"},"asserted":{"type":"boolean"},"faithful":{"type":"string","enum":["ja","teilweise","nein"]},"reason":{"type":"string"},"corrected":{"type":"string"}},"required":["i","asserted","faithful","reason","corrected"]}}},"required":["claims"]}"#;

/// Faithfulness of the not-yet-judged claims of one speech (one call, no tools; Ok with
/// `calls == 0` if there is nothing to do). With `only_checked`, only claims that already have a
/// `claim_check` row are judged. Returns the usage and the number of claims stored.
#[allow(clippy::too_many_arguments)]
fn faith_speech(conn: &Connection, data_dir: &Path, model: &str, ref_model: &str, ref_variant: &str, pv: i64, sp: &PilotSpeech, only_checked: bool) -> Result<(JobUsage, usize)> {
    conn.execute_batch(FAITH_TABLE)?;
    conn.execute_batch(CHECK_TABLE)?;
    let mname = format!("claude-cli/{model}");
    let reply: Option<String> = conn
        .query_row(
            "SELECT reply FROM claim_pilot WHERE speech_id = ?1 AND model = ?2 AND reasoning = ?3 AND prompt_version = ?4",
            params![sp.id, ref_model, ref_variant, pv],
            |r| r.get(0),
        )
        .optional()?;
    let Some(reply) = reply else { return Ok((JobUsage::default(), 0)) };
    let v: Value = serde_json::from_str(&reply)?;
    let mut todo = Vec::new();
    for (k, c) in v["claims"].as_array().cloned().unwrap_or_default().into_iter().enumerate() {
        let key = format!("{}#{k}", sp.id);
        let have: bool = conn.query_row(
            "SELECT COUNT(*) > 0 FROM claim_faith WHERE claim_key = ?1 AND ref_model = ?2 AND ref_variant = ?3 AND prompt_version = ?4 AND model = ?5",
            params![key, ref_model, ref_variant, pv, mname],
            |r| r.get(0),
        )?;
        let checked: bool = conn.query_row("SELECT COUNT(*) > 0 FROM claim_check WHERE claim_key = ?1", params![key], |r| r.get(0))?;
        if !have && (checked || !only_checked) {
            todo.push((k, key, c));
        }
    }
    if todo.is_empty() {
        return Ok((JobUsage::default(), 0));
    }
    let list: String = todo.iter().map(|(k, _, c)| format!("{k}. q: {}\n   c: {}\n", c["q"].as_str().unwrap_or(""), c["c"].as_str().unwrap_or(""))).collect();
    let user = format!("Rede von {} ({}), {}:\n\n{}\n\n=== Behauptungen\n{}", sp.speaker, sp.party, sp.date, sp.text, list);
    let r = crate::claudecli::run(
        data_dir,
        &crate::claudecli::CliCall { model, system: FAITH_SYSTEM, user: &user, schema: FAITH_SCHEMA, tools: "", timeout: std::time::Duration::from_secs(600) },
    )?;
    let now = crate::fetch::now_iso();
    let mut done = 0;
    for a in r.value["claims"].as_array().cloned().unwrap_or_default() {
        let i = a["i"].as_u64().unwrap_or(u64::MAX) as usize;
        let Some((_, key, _)) = todo.iter().find(|(k, _, _)| *k == i) else { continue };
        conn.execute(
            "INSERT OR REPLACE INTO claim_faith VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![key, ref_model, ref_variant, pv, mname, a["asserted"] == true, a["faithful"].as_str().unwrap_or("teilweise"),
                    a["reason"].as_str(), a["corrected"].as_str(), now],
        )?;
        done += 1;
    }
    eprintln!("  {}: {} claims, {:.0} s, ≈ ${:.3}", sp.id, todo.len(), r.seconds, r.cost_equiv);
    Ok((JobUsage::of(&r), done))
}

/// Faithfulness for all not-yet-judged claims of one speech (one call; Ok with `calls == 0` if
/// nothing to do). Results in `claim_faith`. Errors of `claudecli::run` are returned unchanged.
#[allow(dead_code)] // used by the night runner (M3+)
pub fn faith_job(conn: &Connection, data_dir: &Path, p: &Pipeline, speech: &PilotSpeech) -> Result<JobUsage> {
    Ok(faith_speech(conn, data_dir, &p.faith_model, &p.ref_model(), &p.ref_variant(), p.prompt_version, speech, false)?.0)
}

/// Faithfulness check (claude -p, no tools): one call per speech with the full text and all
/// claims of the reference run that have a check result. Resumable; results in `claim_faith`.
pub fn faith_cli(conn: &Connection, data_dir: &Path, model: &str, ref_model: &str, ref_variant: &str, set: &[PilotSpeech], only_checked: bool) -> Result<()> {
    conn.execute_batch(FAITH_TABLE)?;
    conn.execute_batch(CHECK_TABLE)?;
    let mname = format!("claude-cli/{model}");
    let (mut calls, mut cost, mut done) = (0, 0.0, 0);
    for sp in set {
        match faith_speech(conn, data_dir, model, ref_model, ref_variant, prompt_version(), sp, only_checked) {
            Ok((u, n)) => {
                calls += u.calls;
                cost += u.cost_equiv;
                done += n;
            }
            Err(e) => {
                if let Some(l) = crate::claudecli::limit_hit(&e) {
                    eprintln!("  {l} — stopping");
                    break;
                }
                // Database / parse errors abort as before; only failed calls are skipped.
                if e.downcast_ref::<rusqlite::Error>().is_some() || e.downcast_ref::<serde_json::Error>().is_some() {
                    return Err(e);
                }
                eprintln!("  {}: call failed: {e:#}", sp.id);
            }
        }
    }
    eprintln!("claims faithful: {done} judged in {calls} calls, ≈ ${cost:.2} list-price equivalent");
    let mut st = conn.prepare(
        "SELECT asserted, faithful, COUNT(*) FROM claim_faith WHERE ref_model = ?1 AND ref_variant = ?2 AND prompt_version = ?3 AND model = ?4 GROUP BY 1, 2 ORDER BY 1 DESC, 2",
    )?;
    for row in st.query_map(params![ref_model, ref_variant, prompt_version(), mname], |r| Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))? {
        let (a, f, n) = row?;
        eprintln!("  asserted {:<5} faithful {:<9} {n}", a, f);
    }
    Ok(())
}

/// Faithfulness result for a claim (asserted, faithful, reason, corrected), if checked.
fn faith(conn: &Connection, key: &str, ref_model: &str, ref_variant: &str) -> Option<(bool, String, Option<String>, Option<String>)> {
    conn.query_row(
        "SELECT asserted, faithful, reason, corrected FROM claim_faith WHERE claim_key = ?1 AND ref_model = ?2 AND ref_variant = ?3 AND prompt_version = ?4 ORDER BY created_at DESC LIMIT 1",
        params![key, ref_model, ref_variant, prompt_version()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .ok()
}

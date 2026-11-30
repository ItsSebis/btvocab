//! LLM labelling jobs (via `llm.rs`, OpenRouter) and the topic × emotion analysis.
//!
//! Tasks (results in `llm_label`, keyed by task, item, model and prompt version, so several
//! models can label the same items side by side):
//! - `topic`: agenda-item titles (XML WP 18+, text protocols WP 1–17) → one major topic of the Comparative Agendas
//!   Project (CAP), 25 titles per request.
//! - `emotion`: a fixed, stratified sample of sentences (table `emo_sample`) → the ed8 emotions
//!   they express; validates the dictionary (`emotion.rs`) against the model, 20 per request.
//!
//! Jobs are resumable: every answered batch is committed; items missing from a reply stay pending
//! and are retried, up to `MAX_ITEM_ATTEMPTS` per item (then reported and skipped).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::analyze::{SummaryOptions, population_where};
use crate::emotion::{self, EMOTIONS};
use crate::llm::{Client, extract_json};
use crate::{dip, fetch, stats, text};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS llm_label (
    task           TEXT NOT NULL,      -- 'topic' | 'emotion'
    item_id        TEXT NOT NULL,
    model          TEXT NOT NULL,
    prompt_version INTEGER NOT NULL,
    label          TEXT NOT NULL,      -- topic: CAP code; emotion: comma-separated keys ('' = none)
    created_at     TEXT NOT NULL,
    PRIMARY KEY (task, item_id, model, prompt_version)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS llm_fail (
    task TEXT NOT NULL, item_id TEXT NOT NULL, model TEXT NOT NULL, prompt_version INTEGER NOT NULL,
    attempts INTEGER NOT NULL, error TEXT,
    PRIMARY KEY (task, item_id, model, prompt_version)
) WITHOUT ROWID;
-- One row per request: measured tokens and time (cost estimates in `llm compare`).
CREATE TABLE IF NOT EXISTS llm_usage (
    task TEXT NOT NULL, model TEXT NOT NULL, at TEXT NOT NULL,
    items INTEGER NOT NULL, answered INTEGER NOT NULL,
    prompt_tokens INTEGER NOT NULL, completion_tokens INTEGER NOT NULL, seconds REAL NOT NULL
);
-- Fixed validation sample for the emotion task (built once, deterministic).
CREATE TABLE IF NOT EXISTS emo_sample (
    id          TEXT PRIMARY KEY,      -- speech id + '#' + sentence index
    speech_id   TEXT NOT NULL,
    wahlperiode INTEGER NOT NULL,
    party       TEXT NOT NULL,
    sentence    TEXT NOT NULL,
    dict_labels TEXT NOT NULL          -- ed8 dictionary emotions in the sentence
) WITHOUT ROWID;
"#;

const MAX_ITEM_ATTEMPTS: i64 = 3;

/// Comparative Agendas Project major topics (+ 0 for purely procedural items).
pub const CAP_TOPICS: &[(u16, &str, &str)] = &[
    (1, "Wirtschaft & Finanzen", "Macroeconomics (budget, taxes, inflation, monetary policy)"),
    (2, "Bürgerrechte", "Civil rights, minorities, civil liberties, data protection, discrimination"),
    (3, "Gesundheit", "Health"),
    (4, "Landwirtschaft", "Agriculture, food, fisheries"),
    (5, "Arbeit", "Labour, employment, wages, pensions-as-labour, workers' rights"),
    (6, "Bildung", "Education, research funding of universities"),
    (7, "Umwelt & Klima", "Environment, climate protection"),
    (8, "Energie", "Energy"),
    (9, "Migration", "Immigration, asylum, integration, citizenship"),
    (10, "Verkehr", "Transportation"),
    (12, "Innere Sicherheit & Recht", "Law, crime, police, justice, family law"),
    (13, "Soziales", "Social welfare, family benefits, poverty, pensions, disability"),
    (14, "Wohnen & Stadt", "Housing, urban development"),
    (15, "Wirtschaftsordnung", "Domestic commerce, banking, consumer protection, SMEs, competition"),
    (16, "Verteidigung", "Defence, armed forces, military missions"),
    (17, "Digitales & Technik", "Technology, science, digitalisation, telecommunications, space"),
    (18, "Außenhandel", "Foreign trade"),
    (19, "Außenpolitik & EU", "International affairs, foreign aid, EU affairs"),
    (20, "Staat & Verwaltung", "Government operations, parliament, elections, public service, federalism"),
    (21, "Raumordnung", "Public lands, water management, regional planning"),
    (23, "Kultur & Medien", "Culture, media, sports, religion, remembrance"),
    (0, "Verfahren", "Purely procedural without a policy subject (question time without topic, elections of officials, rules of procedure)"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Task {
    Topic,
    Emotion,
}

impl Task {
    pub fn name(self) -> &'static str {
        match self {
            Task::Topic => "topic",
            Task::Emotion => "emotion",
        }
    }
    /// v2 (2026-11-29, after a manual review of v1 labels): budget-section rule and fixed codes
    /// for recurring ethics debates (topics); stricter "clearly expressed" rule (emotions).
    pub fn prompt_version(self) -> i64 {
        2
    }
    fn batch(self) -> usize {
        match self {
            Task::Topic => 25,
            Task::Emotion => 20,
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "topic" | "topics" => Ok(Task::Topic),
            "emotion" | "emotions" => Ok(Task::Emotion),
            _ => bail!("unknown task {s:?} (topics | emotions)"),
        }
    }
}

pub struct Item {
    pub id: String,
    pub text: String,
}

/// Agenda-item title as stored → the text sent to the model.
fn title_text(t: &str) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(400).collect()
}

pub fn title_id(title: &str) -> String {
    dip::fingerprint(title_text(title).as_bytes())
}

/// Distinct agenda titles (XML speeches), most-debated first.
pub fn topic_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(
        "SELECT top_title, COUNT(*) n FROM speech
         WHERE source IN ('bt-xml', 'bt-text') AND top_title IS NOT NULL AND TRIM(top_title) <> ''
         GROUP BY top_title ORDER BY n DESC, top_title",
    )?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for r in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let t = r?;
        let id = title_id(&t);
        if seen.insert(id.clone()) {
            out.push(Item { id, text: title_text(&t) });
        }
    }
    Ok(out)
}

pub(crate) fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Build the stratified emotion sample once (WP × party, MPs, speeches ≥ 50 tokens; one sentence
/// of 8–60 words per sampled speech). Deterministic: selection by hash, not by RNG state.
pub fn ensure_emotion_sample(conn: &mut Connection, size: usize) -> Result<usize> {
    let have: i64 = conn.query_row("SELECT COUNT(*) FROM emo_sample", [], |r| r.get(0))?;
    if have > 0 {
        return Ok(have as usize);
    }
    let o = SummaryOptions {
        wahlperioden: vec![18, 19, 20, 21],
        min_tokens: 50,
        exclude_government: true,
        min_speakers: 0,
        bootstrap_iters: 0,
        by_bloc: false,
    };
    let sql = format!(
        "SELECT s.id, s.wahlperiode, s.party FROM speech s JOIN metrics m ON m.speech_id = s.id
         WHERE {} AND s.party <> 'fraktionslos'",
        population_where(&o)
    );
    let mut strata: BTreeMap<(i64, String), Vec<String>> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        for r in stmt.query_map(rusqlite::params_from_iter(o.wahlperioden.iter()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        })? {
            let (id, wp, p) = r?;
            strata.entry((wp, p)).or_default().push(id);
        }
    }
    strata.retain(|_, v| v.len() >= 200);
    let per = size.div_ceil(strata.len().max(1));
    let tx = conn.transaction()?;
    let mut n = 0;
    {
        let mut get = tx.prepare("SELECT text FROM speech WHERE id = ?1")?;
        let mut ins = tx.prepare(
            "INSERT INTO emo_sample (id, speech_id, wahlperiode, party, sentence, dict_labels)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for ((wp, party), mut ids) in strata {
            ids.sort_by_key(|id| fnv(&format!("emo-sample/{id}")));
            let mut taken = 0;
            for id in ids {
                if taken == per {
                    break;
                }
                let t: String = get.query_row([&id], |r| r.get(0))?;
                let sents: Vec<&str> = text::sentences(&t)
                    .into_iter()
                    .filter(|s| (8..=60).contains(&text::words(s).len()))
                    .collect();
                if sents.is_empty() {
                    continue;
                }
                let i = (fnv(&id) % sents.len() as u64) as usize;
                let e = emotion::emotion(sents[i]);
                let dict: Vec<&str> =
                    EMOTIONS.iter().zip(e.rates).filter(|(_, r)| *r > 0.0).map(|(k, _)| *k).collect();
                ins.execute(params![format!("{id}#{i}"), id, wp, party, sents[i], dict.join(",")])?;
                taken += 1;
                n += 1;
            }
        }
    }
    tx.commit()?;
    eprintln!("emotion sample: {n} sentences ({per} per WP × party stratum)");
    Ok(n)
}

pub fn emotion_items(conn: &Connection) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare("SELECT id, sentence FROM emo_sample ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok(Item { id: r.get(0)?, text: r.get(1)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn prompts(task: Task, batch: &[&Item]) -> (String, String) {
    let list: String =
        batch.iter().enumerate().map(|(i, it)| format!("{}. {}\n", i + 1, it.text)).collect();
    match task {
        Task::Topic => {
            let codes: String =
                CAP_TOPICS.iter().map(|(c, _, en)| format!("{c}: {en}\n")).collect();
            (
                "You classify agenda items of the German Bundestag into the major topics of the \
                 Comparative Agendas Project (CAP). You answer with JSON only."
                    .into(),
                format!(
                    "Topic codes:\n{codes}\nRules: choose the single major topic of the item's main \
                     policy subject (ignore procedural wording like 'Erste Beratung', 'Beschlussempfehlung', \
                     'Drucksache'). If an item bundles several bills (a), b), …), use the first. \
                     'Aktuelle Stunde', 'Vereinbarte Debatte' and 'Befragung' items get the topic of \
                     their subject; use 0 only if there is no policy subject at all. \
                     Budget sections ('Einzelplan NN <Ministerium>') take the policy area of that \
                     ministry (Arbeit und Soziales → 13, Wirtschaft → 15, Inneres → 12, Bildung und \
                     Forschung → 6, Entwicklung → 19); the budget law as a whole (Haushaltsgesetz), the \
                     Finance ministry and the Bundesrechnungshof → 1; Chancellery, Bundespräsident, \
                     Bundestag, Bundesrat → 20. Abortion → 2; assisted suicide, organ donation, \
                     vaccination → 3.\n\n\
                     Agenda items:\n{list}\n\
                     Answer with a JSON array, one object per item, in order: \
                     [{{\"id\": 1, \"topic\": <code>}}, …]"
                ),
            )
        }
        Task::Emotion => (
            "You annotate emotions in sentences from German parliamentary speeches. You answer \
             with JSON only."
                .into(),
            format!(
                "For each sentence, list the emotions the speaker expresses or appeals to, from: \
                 anger (Ärger/Wut, Empörung), fear (Angst, Sorge, Bedrohung), disgust (Ekel, \
                 Verachtung), sadness (Trauer, Leid, Bedauern), joy (Freude, Zufriedenheit), \
                 enthusiasm (Begeisterung, Tatendrang), pride (Stolz, Anerkennung), hope \
                 (Hoffnung, Zuversicht). Several or none are possible. Negated mentions (\"keine \
                 Gefahr\") and ritual politeness (\"Vielen Dank\", \"Liebe Kolleginnen\") are no \
                 emotion. Only label an emotion that is clearly expressed or appealed to; plain \
                 factual statements, policy descriptions, procedural remarks, questions and mild \
                 disagreement get an empty list. Sarcasm and indignation count (usually anger). \
                 Judge the sentence on its own.\n\nSentences:\n{list}\n\
                 Answer with a JSON array, one object per sentence, in order: \
                 [{{\"id\": 1, \"emotions\": [\"anger\", …]}}, …] (empty list for none)."
            ),
        ),
    }
}

/// Parse a batch reply → (item index, label). Items that are missing or malformed are skipped.
fn parse_reply(task: Task, reply: &str, n: usize) -> Result<Vec<(usize, String)>> {
    let v = match extract_json(reply) {
        Ok(v) => v,
        // Truncated or malformed array: salvage the complete flat objects `{...}` it contains.
        Err(e) => {
            let mut objs = Vec::new();
            let mut rest = reply;
            while let Some(a) = rest.find('{') {
                let Some(b) = rest[a..].find('}') else { break };
                if let Ok(o) = serde_json::from_str::<Value>(&rest[a..=a + b]) {
                    objs.push(o);
                }
                rest = &rest[a + b + 1..];
            }
            if objs.is_empty() {
                return Err(e);
            }
            Value::Array(objs)
        }
    };
    let arr = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.values().find_map(|x| x.as_array().cloned()).unwrap_or_default(),
        _ => vec![],
    };
    let codes: HashSet<u16> = CAP_TOPICS.iter().map(|(c, _, _)| *c).collect();
    let mut out = Vec::new();
    for (pos, o) in arr.iter().enumerate() {
        let idx = o.get("id").and_then(Value::as_u64).map(|i| i as usize).unwrap_or(pos + 1);
        if idx == 0 || idx > n {
            continue;
        }
        let label = match task {
            Task::Topic => {
                let c = o.get("topic").and_then(|t| {
                    t.as_u64().or_else(|| t.as_str().and_then(|s| s.trim().parse().ok()))
                });
                match c {
                    Some(c) if codes.contains(&(c as u16)) => c.to_string(),
                    _ => continue,
                }
            }
            Task::Emotion => {
                let Some(list) = o.get("emotions").and_then(Value::as_array) else { continue };
                let mut ks: Vec<&str> = list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter_map(|k| EMOTIONS.iter().find(|e| e.eq_ignore_ascii_case(k)).copied())
                    .collect();
                ks.sort_by_key(|k| EMOTIONS.iter().position(|e| e == k));
                ks.dedup();
                ks.join(",")
            }
        };
        out.push((idx - 1, label));
    }
    Ok(out)
}

pub struct RunOptions {
    pub model: String,
    /// Stop after this many items were labelled in this run (None = all).
    pub limit: Option<usize>,
    /// Only these item ids (for `compare`); None = all items of the task.
    pub only: Option<HashSet<String>>,
}

/// Label all pending items of `task` with `model`. Returns (labelled now, still pending).
pub fn run(conn: &mut Connection, client: &mut Client, task: Task, items: &[Item], o: &RunOptions) -> Result<(usize, usize)> {
    conn.execute_batch(SCHEMA)?;
    let pv = task.prompt_version();
    let done: HashSet<String> = conn
        .prepare("SELECT item_id FROM llm_label WHERE task = ?1 AND model = ?2 AND prompt_version = ?3")?
        .query_map(params![task.name(), o.model, pv], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let failed: HashMap<String, i64> = conn
        .prepare("SELECT item_id, attempts FROM llm_fail WHERE task = ?1 AND model = ?2 AND prompt_version = ?3")?
        .query_map(params![task.name(), o.model, pv], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let pending: Vec<&Item> = items
        .iter()
        .filter(|it| o.only.as_ref().is_none_or(|s| s.contains(&it.id)))
        .filter(|it| !done.contains(&it.id))
        .filter(|it| failed.get(&it.id).copied().unwrap_or(0) < MAX_ITEM_ATTEMPTS)
        .collect();
    let target = o.limit.map_or(pending.len(), |l| l.min(pending.len()));
    eprintln!(
        "{}: {} items, {} done, {} pending (labelling {target} with {})",
        task.name(),
        items.len(),
        done.len(),
        pending.len(),
        o.model
    );
    let mut labelled = 0;
    let mut tokens = (0u64, 0u64);
    // Work queue of batches; a batch whose reply cannot be used is split in halves and retried
    // (free models sometimes ramble past max_tokens on long batches).
    let mut queue: std::collections::VecDeque<Vec<&Item>> =
        pending[..target].chunks(task.batch()).map(|c| c.to_vec()).collect();
    while let Some(chunk) = queue.pop_front() {
        let (sys, user) = prompts(task, &chunk);
        let reply = match client.chat(&o.model, &sys, &user) {
            Ok(r) => Ok(r),
            Err(e) if e.downcast_ref::<crate::llm::Fatal>().is_some() => return Err(e),
            Err(e) => Err(e),
        };
        let result = reply.and_then(|r| {
            tokens.0 += r.prompt_tokens;
            tokens.1 += r.completion_tokens;
            let parsed = parse_reply(task, &r.content, chunk.len());
            conn.execute(
                "INSERT INTO llm_usage (task, model, at, items, answered, prompt_tokens, completion_tokens, seconds)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![task.name(), o.model, fetch::now_iso(), chunk.len() as i64,
                        parsed.as_ref().map_or(0, |p| p.len() as i64), r.prompt_tokens as i64,
                        r.completion_tokens as i64, r.seconds],
            )?;
            parsed
        });
        let (got, err) = match result {
            Ok(g) => (g, None),
            Err(e) => (vec![], Some(format!("{e:#}"))),
        };
        if got.is_empty() && chunk.len() >= 6 {
            let half = chunk.len() / 2;
            eprintln!("  batch of {} failed ({}); retrying as two halves", chunk.len(), err.as_deref().unwrap_or("no usable answers"));
            queue.push_front(chunk[half..].to_vec());
            queue.push_front(chunk[..half].to_vec());
            continue;
        }
        let now = fetch::now_iso();
        let tx = conn.transaction()?;
        let mut answered = HashSet::new();
        for (i, label) in &got {
            tx.execute(
                "INSERT OR REPLACE INTO llm_label (task, item_id, model, prompt_version, label, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![task.name(), chunk[*i].id, o.model, pv, label, now],
            )?;
            answered.insert(*i);
        }
        for (i, it) in chunk.iter().enumerate() {
            if !answered.contains(&i) {
                tx.execute(
                    "INSERT INTO llm_fail (task, item_id, model, prompt_version, attempts, error)
                     VALUES (?1, ?2, ?3, ?4, 1, ?5)
                     ON CONFLICT DO UPDATE SET attempts = attempts + 1, error = excluded.error",
                    params![task.name(), it.id, o.model, pv, err.as_deref().unwrap_or("missing in reply")],
                )?;
            }
        }
        tx.commit()?;
        labelled += answered.len();
        eprintln!(
            "  {labelled}/{target} labelled ({} of {} in this batch{}) · tokens in/out {}/{}",
            answered.len(),
            chunk.len(),
            err.map(|e| format!("; error: {e}")).unwrap_or_default(),
            tokens.0,
            tokens.1
        );
    }
    let still: i64 = items.len() as i64
        - conn.query_row(
            "SELECT COUNT(*) FROM llm_label WHERE task = ?1 AND model = ?2 AND prompt_version = ?3",
            params![task.name(), o.model, pv],
            |r| r.get::<_, i64>(0),
        )?;
    Ok((labelled, still.max(0) as usize))
}

/// Labels of one model for a task: item id → label.
pub fn labels(conn: &Connection, task: Task, model: &str) -> Result<HashMap<String, String>> {
    conn.execute_batch(SCHEMA)?;
    let mut stmt = conn.prepare(
        "SELECT item_id, label FROM llm_label WHERE task = ?1 AND model = ?2 AND prompt_version = ?3",
    )?;
    let rows = stmt.query_map(params![task.name(), model, task.prompt_version()], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn print_status(conn: &Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    let topics = topic_items(conn)?.len();
    let sample: i64 = conn.query_row("SELECT COUNT(*) FROM emo_sample", [], |r| r.get(0))?;
    println!("items: {topics} agenda titles (topics), {sample} sample sentences (emotions)");
    let mut stmt = conn.prepare(
        "SELECT l.task, l.model, COUNT(*), MAX(l.created_at),
                (SELECT COUNT(*) FROM llm_fail f WHERE f.task = l.task AND f.model = l.model
                   AND f.attempts >= ?1)
         FROM llm_label l GROUP BY l.task, l.model ORDER BY l.task, l.model",
    )?;
    let rows = stmt.query_map([MAX_ITEM_ATTEMPTS], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?))
    })?;
    for r in rows {
        let (task, model, n, last, gave_up) = r?;
        let total = if task == "topic" { topics as i64 } else { sample };
        println!(
            "{task:<8} {model:<45} {n:>6}/{total:<6} ({:.1} %)  gave up: {gave_up}  last: {last}",
            100.0 * n as f64 / total.max(1) as f64
        );
    }
    Ok(())
}

// ---------- model comparison ----------

fn kappa(pairs: &[(String, String)]) -> Option<f64> {
    if pairs.is_empty() {
        return None;
    }
    let n = pairs.len() as f64;
    let po = pairs.iter().filter(|(a, b)| a == b).count() as f64 / n;
    let mut ca: HashMap<&str, f64> = HashMap::new();
    let mut cb: HashMap<&str, f64> = HashMap::new();
    for (a, b) in pairs {
        *ca.entry(a).or_default() += 1.0;
        *cb.entry(b).or_default() += 1.0;
    }
    let pe: f64 = ca.iter().map(|(k, v)| v / n * cb.get(k).copied().unwrap_or(0.0) / n).sum();
    Some(if pe >= 1.0 { 1.0 } else { (po - pe) / (1.0 - pe) })
}

fn has(labels: &str, emo: &str) -> bool {
    labels.split(',').any(|k| k == emo)
}

fn group_has(labels: &str, group: &[&str]) -> bool {
    group.iter().any(|e| has(labels, e))
}

/// Print agreement of `other` (and, for emotions, of both models and the ed8 dictionary).
pub fn report_compare(conn: &Connection, task: Task, base: &str, other: &str, ids: &HashSet<String>) -> Result<()> {
    let a = labels(conn, task, base)?;
    let b = labels(conn, task, other)?;
    let both: Vec<&String> = {
        let mut v: Vec<&String> = ids.iter().filter(|i| a.contains_key(*i) && b.contains_key(*i)).collect();
        v.sort();
        v
    };
    println!("\n{}: {} items labelled by both\n  A = {base}\n  B = {other}", task.name(), both.len());
    if both.is_empty() {
        return Ok(());
    }
    let pairs = |f: &dyn Fn(&str) -> String, g: &HashMap<String, String>, h: &dyn Fn(&String) -> String| -> Vec<(String, String)> {
        both.iter().map(|i| (f(&g[*i]), h(i))).collect()
    };
    let line = |name: &str, p: &[(String, String)]| {
        let agree = p.iter().filter(|(x, y)| x == y).count() as f64 / p.len() as f64;
        println!("  {name:<28} agreement {:>5.1} %   Cohen's κ {:>5.2}", 100.0 * agree, kappa(p).unwrap_or(f64::NAN));
    };
    match task {
        Task::Topic => {
            let p = pairs(&|s| s.to_string(), &a, &|i| b[i].clone());
            line("topic (A vs B)", &p);
            let mut conf: BTreeMap<(String, String), usize> = BTreeMap::new();
            for (x, y) in p.iter().filter(|(x, y)| x != y) {
                *conf.entry((x.clone(), y.clone())).or_default() += 1;
            }
            let mut top: Vec<_> = conf.into_iter().collect();
            top.sort_by(|x, y| y.1.cmp(&x.1));
            let name = |c: &str| {
                CAP_TOPICS.iter().find(|(k, _, _)| k.to_string() == c).map_or(c.to_string(), |(_, de, _)| de.to_string())
            };
            println!("  most frequent disagreements (A → B):");
            for ((x, y), n) in top.into_iter().take(8) {
                println!("    {n:>4}  {} → {}", name(&x), name(&y));
            }
        }
        Task::Emotion => {
            let dict: HashMap<String, String> = conn
                .prepare("SELECT id, dict_labels FROM emo_sample")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let neg = &EMOTIONS[..4];
            let pos = &EMOTIONS[4..];
            let yes = |x: bool| if x { "1".to_string() } else { "0".to_string() };
            println!("  per emotion (presence in the sentence):     A vs B            A vs dictionary   B vs dictionary");
            let mut rows: Vec<(String, Box<dyn Fn(&str) -> bool>)> =
                vec![("any negative".into(), Box::new(move |l: &str| group_has(l, neg))),
                     ("any positive".into(), Box::new(move |l: &str| group_has(l, pos)))];
            for e in EMOTIONS {
                rows.push((e.to_string(), Box::new(move |l: &str| has(l, e))));
            }
            for (name, f) in rows {
                let ab: Vec<(String, String)> = both.iter().map(|i| (yes(f(&a[*i])), yes(f(&b[*i])))).collect();
                let ad: Vec<(String, String)> = both.iter().map(|i| (yes(f(&a[*i])), yes(f(dict.get(*i).map_or("", |s| s))))).collect();
                let bd: Vec<(String, String)> = both.iter().map(|i| (yes(f(&b[*i])), yes(f(dict.get(*i).map_or("", |s| s))))).collect();
                let pct = |p: &[(String, String)]| 100.0 * p.iter().filter(|(x, y)| x == y).count() as f64 / p.len() as f64;
                let base_rate = 100.0 * ab.iter().filter(|(x, _)| x == "1").count() as f64 / ab.len() as f64;
                println!(
                    "  {name:<14} (A: {base_rate:>4.1} % of sentences)  {:>5.1} % κ {:>5.2}   {:>5.1} % κ {:>5.2}   {:>5.1} % κ {:>5.2}",
                    pct(&ab), kappa(&ab).unwrap_or(f64::NAN),
                    pct(&ad), kappa(&ad).unwrap_or(f64::NAN),
                    pct(&bd), kappa(&bd).unwrap_or(f64::NAN)
                );
            }
        }
    }
    println!("  (κ: 1 = perfect, > 0.6 substantial, 0.4–0.6 moderate, < 0.4 weak agreement beyond chance)");
    Ok(())
}

/// Items to use for a comparison: the first `n` (by id) that the base model has labelled.
pub fn compare_ids(conn: &Connection, task: Task, base: &str, n: usize) -> Result<HashSet<String>> {
    let mut ids: Vec<String> = labels(conn, task, base)?.into_keys().collect();
    ids.sort_by_key(|i| fnv(&format!("compare/{i}")));
    ids.truncate(n);
    Ok(ids.into_iter().collect())
}

// ---------- topic × emotion ----------

pub struct TopicEmotion {
    pub model: String,
    pub titles_total: usize,
    pub titles_labelled: usize,
    pub speeches_total: usize,
    pub speeches_labelled: usize,
    /// wp → (speeches, speeches with a topic)
    pub wp_coverage: BTreeMap<u16, (usize, usize)>,
    /// (wp, topic) → (speeches, mean negative, mean positive) over all parties.
    pub topic_level: BTreeMap<(u16, u16), (usize, f64, f64)>,
    /// (wp, party, topic) → (speeches, speakers, mean negative, mean positive)
    pub cells: BTreeMap<(u16, String, u16), (usize, usize, f64, f64)>,
    /// (wp, party) → topic-adjusted negative / positive (speaker bootstrap), speeches
    pub adjusted: BTreeMap<(u16, String), (stats::BootstrapCi, stats::BootstrapCi, usize)>,
    /// (wp, bloc) → same, pooled over all speeches of the governing parties / the opposition.
    pub adjusted_blocs: BTreeMap<(u16, String), (stats::BootstrapCi, stats::BootstrapCi, usize)>,
    /// (wp, party) → share of the party's speeches on the WP's most negative third of topics
    pub hot_share: BTreeMap<(u16, String), f64>,
}

pub fn topic_emotion(conn: &Connection, model: &str, wps: &[u16], iters: usize) -> Result<TopicEmotion> {
    let lab = labels(conn, Task::Topic, model)?;
    let topic_of: HashMap<String, u16> = lab.iter().filter_map(|(k, v)| Some((k.clone(), v.parse().ok()?))).collect();
    let titles_total = topic_items(conn)?.len();
    let o = SummaryOptions {
        wahlperioden: wps.to_vec(),
        min_tokens: 50,
        exclude_government: true,
        min_speakers: 0,
        bootstrap_iters: iters,
        by_bloc: false,
    };
    let sql = format!(
        "SELECT s.wahlperiode, s.party, COALESCE(s.speaker_id, s.speaker_name, s.id), s.top_title,
                e.emo_negative, e.emo_positive, s.date
         FROM speech s JOIN metrics m ON m.speech_id = s.id
              JOIN metrics_emotion e ON e.speech_id = s.id AND e.version = {}
         WHERE {} AND s.source IN ('bt-xml', 'bt-text') AND s.party <> 'fraktionslos'",
        emotion::EMOTION_VERSION,
        population_where(&o)
    );
    struct R { wp: u16, party: String, speaker: String, topic: Option<u16>, neg: f64, pos: f64, date: String }
    let mut stmt = conn.prepare(&sql)?;
    let rows: Vec<R> = stmt
        .query_map(rusqlite::params_from_iter(o.wahlperioden.iter()), |r| {
            let t: Option<String> = r.get(3)?;
            Ok(R {
                wp: r.get(0)?,
                party: r.get(1)?,
                speaker: r.get(2)?,
                topic: t.and_then(|t| topic_of.get(&title_id(&t)).copied()),
                neg: r.get(4)?,
                pos: r.get(5)?,
                date: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let labelled: Vec<&R> = rows.iter().filter(|r| r.topic.is_some_and(|t| t != 0)).collect();
    let mut topic_level: BTreeMap<(u16, u16), (usize, f64, f64)> = BTreeMap::new();
    for r in &labelled {
        let e = topic_level.entry((r.wp, r.topic.unwrap())).or_default();
        e.0 += 1;
        e.1 += r.neg;
        e.2 += r.pos;
    }
    for v in topic_level.values_mut() {
        v.1 /= v.0 as f64;
        v.2 /= v.0 as f64;
    }
    let mut cell_acc: BTreeMap<(u16, String, u16), (usize, HashSet<&str>, f64, f64)> = BTreeMap::new();
    let mut adj: BTreeMap<(u16, String), (Vec<(&str, f64)>, Vec<(&str, f64)>)> = BTreeMap::new();
    let mut adj_b: BTreeMap<(u16, String), (Vec<(&str, f64)>, Vec<(&str, f64)>)> = BTreeMap::new();
    for r in &labelled {
        let t = r.topic.unwrap();
        let c = cell_acc.entry((r.wp, r.party.clone(), t)).or_default();
        c.0 += 1;
        c.1.insert(&r.speaker);
        c.2 += r.neg;
        c.3 += r.pos;
        let lvl = topic_level[&(r.wp, t)];
        let a = adj.entry((r.wp, r.party.clone())).or_default();
        a.0.push((&r.speaker, r.neg - lvl.1));
        a.1.push((&r.speaker, r.pos - lvl.2));
        if let Some(b) = crate::interactions::bloc_on(&r.party, &r.date) {
            let a = adj_b.entry((r.wp, b.to_string())).or_default();
            a.0.push((&r.speaker, r.neg - lvl.1));
            a.1.push((&r.speaker, r.pos - lvl.2));
        }
    }
    let cells = cell_acc
        .into_iter()
        .map(|(k, (n, s, neg, pos))| (k, (n, s.len(), neg / n as f64, pos / n as f64)))
        .collect();
    let boot = |m: BTreeMap<(u16, String), (Vec<(&str, f64)>, Vec<(&str, f64)>)>| -> BTreeMap<(u16, String), (stats::BootstrapCi, stats::BootstrapCi, usize)> {
        m.into_iter()
            .filter_map(|(k, (n, p))| {
                let len = n.len();
                Some((k, (stats::speaker_bootstrap(&n, iters, 0.95, 42)?, stats::speaker_bootstrap(&p, iters, 0.95, 42)?, len)))
            })
            .collect()
    };
    let adjusted = boot(adj);
    let adjusted_blocs = boot(adj_b);
    // Hot topics: per WP, the most negative third of topics (≥ 30 speeches).
    let mut hot_share = BTreeMap::new();
    for wp in wps {
        let mut lv: Vec<(u16, f64)> = topic_level
            .iter()
            .filter(|((w, _), v)| w == wp && v.0 >= 30)
            .map(|((_, t), v)| (*t, v.1))
            .collect();
        lv.sort_by(|a, b| b.1.total_cmp(&a.1));
        let hot: HashSet<u16> = lv.iter().take(lv.len().div_ceil(3)).map(|(t, _)| *t).collect();
        let mut tot: HashMap<&str, (usize, usize)> = HashMap::new();
        for r in labelled.iter().filter(|r| r.wp == *wp) {
            let e = tot.entry(&r.party).or_default();
            e.0 += 1;
            e.1 += usize::from(hot.contains(&r.topic.unwrap()));
        }
        for (p, (n, h)) in tot {
            hot_share.insert((*wp, p.to_string()), h as f64 / n as f64);
        }
    }
    Ok(TopicEmotion {
        model: model.to_string(),
        titles_total,
        titles_labelled: lab.len(),
        speeches_total: rows.len(),
        speeches_labelled: rows.iter().filter(|r| r.topic.is_some()).count(),
        wp_coverage: rows.iter().fold(BTreeMap::new(), |mut m, r| {
            let e: &mut (usize, usize) = m.entry(r.wp).or_default();
            e.0 += 1;
            e.1 += usize::from(r.topic.is_some());
            m
        }),
        topic_level,
        cells,
        adjusted,
        adjusted_blocs,
        hot_share,
    })
}

pub fn topic_label(code: u16) -> &'static str {
    CAP_TOPICS.iter().find(|(c, _, _)| *c == code).map_or("?", |(_, de, _)| de)
}

pub fn write_csv(path: &Path, te: &TopicEmotion) -> Result<()> {
    let mut w = csv::Writer::from_path(path)?;
    w.write_record(["wahlperiode", "party", "topic_code", "topic", "speeches", "speakers", "negative_per_1000", "positive_per_1000", "topic_negative_all", "topic_positive_all"])?;
    for ((wp, party, t), (n, s, neg, pos)) in &te.cells {
        let lv = te.topic_level[&(*wp, *t)];
        w.write_record([wp.to_string(), party.clone(), t.to_string(), topic_label(*t).to_string(), n.to_string(), s.to_string(),
            format!("{neg:.3}"), format!("{pos:.3}"), format!("{:.3}", lv.1), format!("{:.3}", lv.2)])?;
    }
    w.flush()?;
    Ok(())
}

pub fn to_json(te: &TopicEmotion) -> Value {
    let ci = |c: &stats::BootstrapCi| json!({"est": c.estimate, "lo": c.lo, "hi": c.hi, "n": c.n_speakers});
    let mut wps: BTreeMap<String, Value> = BTreeMap::new();
    let wp_list: Vec<u16> = te.topic_level.keys().map(|(w, _)| *w).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    for wp in wp_list {
        let adjusted: Vec<Value> = te
            .adjusted
            .iter()
            .filter(|((w, _), _)| *w == wp)
            .map(|((_, p), (n, pz, len))| json!({"party": p, "neg": ci(n), "pos": ci(pz), "speeches": len,
                "hot_share": te.hot_share.get(&(wp, p.clone()))}))
            .collect();
        let blocs: Vec<Value> = te
            .adjusted_blocs
            .iter()
            .filter(|((w, _), _)| *w == wp)
            .map(|((_, b), (n, pz, len))| json!({"bloc": b, "neg": ci(n), "pos": ci(pz), "speeches": len}))
            .collect();
        let cells: Vec<Value> = te
            .cells
            .iter()
            .filter(|((w, _, _), _)| *w == wp)
            .map(|((_, p, t), (n, s, neg, pos))| json!([p, t, n, s, (neg * 100.0).round() / 100.0, (pos * 100.0).round() / 100.0]))
            .collect();
        let level: Vec<Value> = te
            .topic_level
            .iter()
            .filter(|((w, _), _)| *w == wp)
            .map(|((_, t), (n, neg, pos))| json!([t, n, (neg * 100.0).round() / 100.0, (pos * 100.0).round() / 100.0]))
            .collect();
        let (n, lab) = te.wp_coverage.get(&wp).copied().unwrap_or((0, 0));
        wps.insert(wp.to_string(), json!({"adjusted": adjusted, "adjusted_blocs": blocs, "cells": cells, "topics": level,
            "speeches": n, "speeches_with_topic": lab}));
    }
    json!({
        "model": te.model,
        "topics": CAP_TOPICS.iter().filter(|(c, _, _)| *c != 0).map(|(c, de, _)| json!([c, de])).collect::<Vec<_>>(),
        "coverage": {"titles_total": te.titles_total, "titles_labelled": te.titles_labelled,
                     "speeches_total": te.speeches_total, "speeches_labelled": te.speeches_labelled},
        "cell_fields": ["party", "topic", "speeches", "speakers", "neg", "pos"],
        "topic_fields": ["topic", "speeches", "neg", "pos"],
        "wps": wps,
    })
}

pub fn print_summary(te: &TopicEmotion) {
    println!(
        "topic × emotion (topic model {}): {}/{} agenda titles labelled; {}/{} speeches with a topic",
        te.model, te.titles_labelled, te.titles_total, te.speeches_labelled, te.speeches_total
    );
    let mut wp = 0;
    for ((w, p), (n, pz, len)) in &te.adjusted {
        if *w != wp {
            wp = *w;
            println!("\nWP {wp}: emotion words per 1,000, relative to the average speech on the same topic (MPs)");
            println!("  {:<24} {:>22} {:>22} {:>8} {:>9}", "party", "negative (adj.)", "positive (adj.)", "speeches", "hot-topic share");
        }
        println!(
            "  {:<24} {:>+7.2} [{:+.2}, {:+.2}] {:>+7.2} [{:+.2}, {:+.2}] {:>8} {:>8.0} %",
            p, n.estimate, n.lo, n.hi, pz.estimate, pz.lo, pz.hi, len,
            100.0 * te.hot_share.get(&(*w, p.clone())).copied().unwrap_or(f64::NAN)
        );
    }
}

/// For the main `llm` command: stored label of an item, if any (used by tests/debugging).
#[allow(dead_code)]
pub fn label_of(conn: &Connection, task: Task, model: &str, id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT label FROM llm_label WHERE task = ?1 AND model = ?2 AND item_id = ?3 AND prompt_version = ?4",
            params![task.name(), model, id, task.prompt_version()],
            |r| r.get(0),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_topic_reply() {
        let r = "```json\n[{\"id\":1,\"topic\":16},{\"id\":2,\"topic\":\"9\"},{\"id\":3,\"topic\":99}]\n```";
        assert_eq!(parse_reply(Task::Topic, r, 3).unwrap(), vec![(0, "16".into()), (1, "9".into())]);
    }

    #[test]
    fn parses_emotion_reply() {
        let r = "[{\"id\":2,\"emotions\":[\"Fear\",\"anger\",\"anger\",\"boredom\"]},{\"id\":1,\"emotions\":[]}]";
        assert_eq!(parse_reply(Task::Emotion, r, 2).unwrap(), vec![(1, "anger,fear".into()), (0, String::new())]);
    }

    #[test]
    fn salvages_truncated_reply() {
        let r = "[{\"id\":1,\"topic\":3},{\"id\":2,\"topic\":7},{\"id\":3,\"to";
        assert_eq!(parse_reply(Task::Topic, r, 3).unwrap(), vec![(0, "3".into()), (1, "7".into())]);
    }

    #[test]
    fn kappa_values() {
        let p = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert!((kappa(&p(&[("a", "a"), ("b", "b")])).unwrap() - 1.0).abs() < 1e-9);
        assert!(kappa(&p(&[("a", "b"), ("b", "a")])).unwrap() < 0.0);
    }
}

// ---------- cost and duration estimates ----------

/// OpenRouter prices in $ per token (public model list, no key needed).
pub fn pricing(model: &str) -> Result<Option<(f64, f64)>> {
    let base = std::env::var("OPENROUTER_BASE_URL").unwrap_or_else(|_| "https://openrouter.ai/api/v1".into());
    let mut resp = crate::dip::agent().get(format!("{base}/models")).call()?;
    if resp.status().as_u16() != 200 {
        return Ok(None);
    }
    let v: Value = serde_json::from_str(&resp.body_mut().with_config().limit(64 << 20).read_to_string()?)?;
    let num = |x: &Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64());
    Ok(v["data"].as_array().and_then(|a| {
        a.iter().find(|m| m["id"] == model).and_then(|m| Some((num(&m["pricing"]["prompt"])?, num(&m["pricing"]["completion"])?)))
    }))
}

struct Usage {
    requests: f64,
    answered: f64,
    prompt: f64,
    completion: f64,
    seconds: f64,
}

fn usage(conn: &Connection, task: Task, model: &str) -> Result<Option<Usage>> {
    let u = conn.query_row(
        "SELECT COUNT(*), SUM(answered), SUM(prompt_tokens), SUM(completion_tokens), SUM(seconds)
         FROM llm_usage WHERE task = ?1 AND model = ?2",
        params![task.name(), model],
        |r| {
            Ok(Usage {
                requests: r.get::<_, i64>(0)? as f64,
                answered: r.get::<_, Option<i64>>(1)?.unwrap_or(0) as f64,
                prompt: r.get::<_, Option<i64>>(2)?.unwrap_or(0) as f64,
                completion: r.get::<_, Option<i64>>(3)?.unwrap_or(0) as f64,
                seconds: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
            })
        },
    )?;
    Ok((u.answered > 0.0).then_some(u))
}

/// Workloads per task: (description, items) — full job and per month of new sessions.
fn workloads(conn: &Connection, task: Task) -> Result<Vec<(String, f64)>> {
    let last: String = conn.query_row("SELECT MAX(date) FROM speech", [], |r| r.get(0))?;
    let year_ago = format!("{}{}", last[..4].parse::<i32>().unwrap_or(2000) - 1, &last[4..]);
    Ok(match task {
        Task::Topic => {
            let total = topic_items(conn)?.len() as f64;
            let recent: f64 = conn.query_row(
                "SELECT COUNT(DISTINCT top_title) FROM speech WHERE source IN ('bt-xml', 'bt-text') AND date > ?1",
                [&year_ago],
                |r| r.get::<_, i64>(0),
            )? as f64;
            vec![
                (format!("all agenda titles 1949–today ({total:.0})"), total),
                (format!("updates: new titles per month (≈ {:.0})", recent / 12.0), recent / 12.0),
            ]
        }
        Task::Emotion => {
            let sample: f64 = conn.query_row("SELECT COUNT(*) FROM emo_sample", [], |r| r.get::<_, i64>(0))? as f64;
            let sents = |cond: &str, arg: &str| -> Result<f64> {
                Ok(conn.query_row(
                    &format!(
                        "SELECT COALESCE(SUM(m.sentences), 0) FROM speech s JOIN metrics m ON m.speech_id = s.id
                         WHERE s.chair_suspect = 0 AND (s.source = 'bt-xml' OR NOT EXISTS (
                               SELECT 1 FROM speech x WHERE x.rede_id = s.rede_id AND x.source = 'bt-xml'))
                           AND {cond}"
                    ),
                    [arg],
                    |r| r.get::<_, i64>(0),
                )? as f64)
            };
            let modern = sents("s.wahlperiode >= ?1", "18")?;
            let all = sents("s.wahlperiode >= ?1", "1")?;
            let month = sents("s.date > ?1", &year_ago)? / 12.0;
            vec![
                (format!("validation sample ({sample:.0} sentences)"), sample),
                (format!("every sentence WP 18–21 (≈ {:.1} M)", modern / 1e6), modern),
                (format!("every sentence 1949–today (≈ {:.1} M)", all / 1e6), all),
                (format!("updates: new sentences per month (≈ {:.0})", month), month),
            ]
        }
    })
}

fn human_duration(secs: f64) -> String {
    if secs < 3600.0 {
        format!("{:.0} min", secs / 60.0)
    } else if secs < 86400.0 * 2.0 {
        format!("{:.1} h", secs / 3600.0)
    } else if secs < 86400.0 * 365.0 {
        format!("{:.0} days", secs / 86400.0)
    } else {
        format!("{:.1} years", secs / 86400.0 / 365.0)
    }
}

/// Print cost and duration estimates for `task` with each model, from measured usage.
pub fn print_costs(conn: &Connection, task: Task, models: &[&str]) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    let loads = workloads(conn, task)?;
    println!("\ncost & duration estimates — {} (from measured tokens per item; prices from OpenRouter now)", task.name());
    for model in models {
        let default = crate::llm::default_model();
        let (u, proxy) = match usage(conn, task, model)? {
            Some(u) => (u, false),
            None => match usage(conn, task, &default)? {
                Some(u) if *model != default => (u, true),
                _ => {
                    println!("  {model}: no measurements yet");
                    continue;
                }
            },
        };
        if proxy {
            println!("  {model}: not measured yet — using the token counts and speed of {default} as a proxy. Those include its hidden reasoning, so for a non-reasoning model this is an upper bound; run `llm compare` with this model for real numbers.");
        }
        let price = pricing(model).ok().flatten();
        let (pin, pout) = (u.prompt / u.answered, u.completion / u.answered);
        let per_req = u.answered / u.requests;
        let sec_req = u.seconds / u.requests;
        println!(
            "  {model}\n    {}: {:.0} requests, {:.1} items/request, {:.0} in + {:.0} out tokens per item, {:.0} s per request",
            if proxy { "proxy" } else { "measured" }, u.requests, per_req, pin, pout, sec_req
        );
        match price {
            Some((a, b)) => println!("    price: ${:.3} / ${:.3} per 1M tokens in/out{}", a * 1e6, b * 1e6, if a == 0.0 && b == 0.0 { " (free)" } else { "" }),
            None => println!("    price: unknown (model not in the OpenRouter list)"),
        }
        let free = price.is_some_and(|(a, b)| a == 0.0 && b == 0.0);
        for (what, items) in &loads {
            let reqs = items / per_req;
            let cost = price.map(|(a, b)| items * (pin * a + pout * b));
            let compute = reqs * sec_req; // one request at a time
            let mut line = format!("    {what:<48} {:>10}", cost.map_or("?".into(), |c| if c < 0.01 && c > 0.0 { "< $0.01".into() } else { format!("${c:.2}") }));
            if free {
                // Free models: 20 requests/min; 50 requests/day without credits, 1000/day with ≥ $10 bought.
                let d50 = reqs / 50.0 * 86400.0;
                let d1000 = (reqs / 1000.0 * 86400.0).max(compute);
                line += &format!("   time: {} at 50 req/day, {} at 1000 req/day", human_duration(d50.max(compute)), human_duration(d1000));
            } else {
                line += &format!("   time: ≈ {} sequential", human_duration(compute));
            }
            println!("{line}");
        }
    }
    println!("  (estimates assume the measured tokens per item hold for the whole corpus; ± 30 % is realistic)");
    Ok(())
}

// ---------- emotion validation: dictionary vs LLM on the fixed sample ----------

/// Wilson 95 % interval for a proportion.
fn wilson(k: usize, n: usize) -> (f64, f64, f64) {
    if n == 0 {
        return (f64::NAN, f64::NAN, f64::NAN);
    }
    let (k, n, z) = (k as f64, n as f64, 1.96f64);
    let p = k / n;
    let d = 1.0 + z * z / n;
    let c = (p + z * z / (2.0 * n)) / d;
    let h = z * ((p * (1.0 - p) + z * z / (4.0 * n)) / n).sqrt() / d;
    (p, c - h, c + h)
}

pub struct EmoGroup {
    pub party: String,
    pub n: usize,
    /// (share, lo, hi) of sentences with any negative / positive emotion
    pub llm_neg: (f64, f64, f64),
    pub dict_neg: (f64, f64, f64),
    pub llm_pos: (f64, f64, f64),
    pub dict_pos: (f64, f64, f64),
}

pub struct EmoValidation {
    pub model: String,
    pub n: usize,
    pub groups: Vec<EmoGroup>,
    /// per emotion + "negative"/"positive": (LLM share, dict share, dict precision, dict recall, κ)
    pub per_emotion: Vec<(String, f64, f64, f64, f64, f64)>,
}

pub fn emotion_validation(conn: &Connection, model: &str) -> Result<EmoValidation> {
    let lab = labels(conn, Task::Emotion, model)?;
    let rows: Vec<(String, String, String)> = conn
        .prepare("SELECT id, party, dict_labels FROM emo_sample")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let rows: Vec<(&str, &str, &str, &str)> = rows
        .iter()
        .filter_map(|(id, p, d)| lab.get(id).map(|l| (id.as_str(), p.as_str(), d.as_str(), l.as_str())))
        .collect();
    let neg = &EMOTIONS[..4];
    let pos = &EMOTIONS[4..];
    let mut by: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (_, p, d, l) in &rows {
        by.entry(p).or_default().push((d, l));
    }
    let groups = by
        .into_iter()
        .map(|(p, v)| {
            let n = v.len();
            let c = |f: &dyn Fn(&(&str, &str)) -> bool| wilson(v.iter().filter(|x| f(x)).count(), n);
            EmoGroup {
                party: p.to_string(),
                n,
                llm_neg: c(&|(_, l)| group_has(l, neg)),
                dict_neg: c(&|(d, _)| group_has(d, neg)),
                llm_pos: c(&|(_, l)| group_has(l, pos)),
                dict_pos: c(&|(d, _)| group_has(d, pos)),
            }
        })
        .collect();
    let mut per_emotion = Vec::new();
    let mut checks: Vec<(String, Box<dyn Fn(&str) -> bool>)> = vec![
        ("negative".into(), Box::new(move |s: &str| group_has(s, neg))),
        ("positive".into(), Box::new(move |s: &str| group_has(s, pos))),
    ];
    for e in EMOTIONS {
        checks.push((e.to_string(), Box::new(move |s: &str| has(s, e))));
    }
    for (name, f) in checks {
        let (mut tp, mut fp, mut fneg, mut ll, mut dd) = (0usize, 0usize, 0usize, 0usize, 0usize);
        let mut pairs = Vec::new();
        for (_, _, d, l) in &rows {
            let (a, b) = (f(l), f(d));
            ll += usize::from(a);
            dd += usize::from(b);
            tp += usize::from(a && b);
            fp += usize::from(!a && b);
            fneg += usize::from(a && !b);
            pairs.push((a.to_string(), b.to_string()));
        }
        let n = rows.len().max(1) as f64;
        per_emotion.push((
            name,
            ll as f64 / n,
            dd as f64 / n,
            tp as f64 / (tp + fp).max(1) as f64,
            tp as f64 / (tp + fneg).max(1) as f64,
            kappa(&pairs).unwrap_or(f64::NAN),
        ));
    }
    Ok(EmoValidation { model: model.to_string(), n: rows.len(), groups, per_emotion })
}

pub fn print_validation(v: &EmoValidation) {
    println!("emotion validation: {} sample sentences labelled by {} (MPs, WP 18–21, one sentence per speech)", v.n, v.model);
    println!("\n  share of sentences with any negative / positive emotion (95 % CI)");
    println!("  {:<24} {:>5}  {:>20} {:>20}   {:>20} {:>20}", "party", "n", "negative: LLM", "dictionary", "positive: LLM", "dictionary");
    let f = |x: (f64, f64, f64)| format!("{:>4.1} % [{:>4.1}–{:>4.1}]", 100.0 * x.0, 100.0 * x.1, 100.0 * x.2);
    for g in &v.groups {
        println!("  {:<24} {:>5}  {:>20} {:>20}   {:>20} {:>20}", g.party, g.n, f(g.llm_neg), f(g.dict_neg), f(g.llm_pos), f(g.dict_pos));
    }
    println!("\n  dictionary vs LLM (LLM as reference)");
    println!("  {:<12} {:>8} {:>8} {:>10} {:>8} {:>6}", "emotion", "LLM %", "dict %", "precision", "recall", "κ");
    for (e, l, d, p, r, k) in &v.per_emotion {
        println!("  {:<12} {:>7.1} {:>8.1} {:>9.0} % {:>6.0} % {:>6.2}", e, 100.0 * l, 100.0 * d, 100.0 * p, 100.0 * r, k);
    }
}

pub fn validation_json(v: &EmoValidation) -> Value {
    let t = |x: (f64, f64, f64)| json!({"est": x.0, "lo": x.1, "hi": x.2});
    json!({
        "model": v.model, "n": v.n,
        "parties": v.groups.iter().map(|g| json!({"party": g.party, "n": g.n,
            "llm_neg": t(g.llm_neg), "dict_neg": t(g.dict_neg), "llm_pos": t(g.llm_pos), "dict_pos": t(g.dict_pos)})).collect::<Vec<_>>(),
        "emotions": v.per_emotion.iter().map(|(e, l, d, p, r, k)| json!({"emotion": e, "llm": l, "dict": d, "precision": p, "recall": r, "kappa": k})).collect::<Vec<_>>(),
    })
}

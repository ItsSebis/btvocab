//! Independent audit of AI fact-check suggestions (`claim_check`), so that a rising confidence can
//! be traced to better evidence rather than to a model that merely sounds surer.
//!
//! Per suggestion:
//! - every cited URL is fetched by us (cached in `source_cache`; HTML → text; PDFs are recorded but
//!   not parsed — no PDF tool installed),
//! - **value check**: does a significant number of the suggestion's `value` (not a year, ≥ 2 digits)
//!   occur in a fetched page of tier amtlich / wissenschaftlich / etablierte Medien?
//! - **quote check** (prompt v3+): does the verbatim `evidence_quote` occur in its page
//!   (normalised; or all its numbers plus ≥ 60 % of its longer words)?
//! - **post-date sources**: cited sources published after the speech date,
//! - **rubric confidence** (v3+): computed by us from the model's checklist and source facts
//!   (tier, read in full, time/definition match, derived values, independent sources),
//! - **audited confidence** = min(model confidence, rubric) capped at 50 % when neither the value
//!   nor a quote could be found in a fetched page published up to the speech date (v9: in any
//!   fetched page — the date rule judges the reference period with today's data).
//!
//! Results go to `claim_audit`; `report` prints metrics per prompt version (calibration included).

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS source_cache (
    url TEXT PRIMARY KEY, status INTEGER NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, fetched_at TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS claim_audit (
    claim_key TEXT NOT NULL, model TEXT NOT NULL, version INTEGER NOT NULL,
    sources INTEGER NOT NULL, reachable INTEGER NOT NULL, pdf INTEGER NOT NULL, post_date INTEGER NOT NULL,
    value_found INTEGER NOT NULL, quotes INTEGER NOT NULL, quotes_found INTEGER NOT NULL,
    evidence_ok INTEGER NOT NULL, model_conf INTEGER, rubric_conf INTEGER, audited_conf INTEGER NOT NULL,
    PRIMARY KEY (claim_key, model, version)
) WITHOUT ROWID;";

pub fn ensure_tables(conn: &Connection) -> Result<()> {
    Ok(conn.execute_batch(SCHEMA)?)
}

const MAX_PAGE: u64 = 8 << 20;

/// Fetch a URL once (cached). Returns (status, kind, normalised text).
fn fetch(conn: &Connection, url: &str) -> Result<(i64, String, String)> {
    if let Some(r) = conn
        .query_row("SELECT status, kind, text FROM source_cache WHERE url = ?1", [url], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?
    {
        return Ok(r);
    }
    let (status, kind, text) = if !url.starts_with("http") {
        (0, "invalid".to_string(), String::new())
    } else {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .into();
        match agent.get(url).header("User-Agent", "Mozilla/5.0 (compatible; btvocab-audit/0.1; research)").call() {
            Err(_) => (0, "error".to_string(), String::new()),
            Ok(mut resp) => {
                let status = resp.status().as_u16() as i64;
                let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
                if ct.contains("pdf") || url.to_lowercase().ends_with(".pdf") {
                    (status, "pdf".to_string(), String::new())
                } else {
                    let body = resp.body_mut().with_config().limit(MAX_PAGE).read_to_string().unwrap_or_default();
                    let text = if ct.contains("html") || body.trim_start().starts_with('<') { html_text(&body) } else { body };
                    (status, "html".to_string(), normalise(&text))
                }
            }
        }
    };
    conn.execute("INSERT OR REPLACE INTO source_cache VALUES (?1, ?2, ?3, ?4, ?5)", params![url, status, kind, text, crate::fetch::now_iso()])?;
    Ok((status, kind, text))
}

/// Strip tags, scripts and styles; decode the common entities.
pub fn html_text(html: &str) -> String {
    let b = html.as_bytes();
    let starts_ci = |i: usize, pat: &str| b.len() >= i + pat.len() && b[i..i + pat.len()].eq_ignore_ascii_case(pat.as_bytes());
    let find_ci = |from: usize, pat: &str| (from..b.len().saturating_sub(pat.len() - 1)).find(|&k| starts_ci(k, pat));
    let mut out = String::with_capacity(html.len() / 3);
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'<' {
            for (open, close) in [("<script", "</script"), ("<style", "</style"), ("<noscript", "</noscript")] {
                if starts_ci(i, open) {
                    i = find_ci(i, close).unwrap_or(b.len());
                    break;
                }
            }
            match b[i.min(b.len())..].iter().position(|&c| c == b'>') {
                Some(e) => i += e + 1,
                None => break,
            }
            out.push(' ');
        } else {
            let next = b[i..].iter().position(|&c| c == b'<').map_or(b.len(), |e| i + e);
            out.push_str(&html[i..next]); // '<' is ASCII, so both ends are char boundaries
            i = next;
        }
    }
    out.replace("&nbsp;", " ").replace("&#160;", " ").replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'")
        .replace("&lt;", "<").replace("&gt;", ">").replace("&auml;", "ä").replace("&ouml;", "ö").replace("&uuml;", "ü")
        .replace("&Auml;", "Ä").replace("&Ouml;", "Ö").replace("&Uuml;", "Ü").replace("&szlig;", "ß").replace("&euro;", "€")
}

/// Lowercase, unify number formats (thousand separators removed, decimal comma → point), collapse
/// whitespace and most punctuation.
pub fn normalise(s: &str) -> String {
    let chars: Vec<char> = s.to_lowercase().chars().collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let is_sep = matches!(c, '.' | ',' | '\u{a0}' | '\u{202f}' | '\'');
        if is_sep && i > 0 && chars[i - 1].is_ascii_digit() && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            // digits after the separator
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j - (i + 1) == 3 {
                i += 1; // thousands separator: exactly three digits follow (2.381.326, 1,000, 7\u{a0}400)
                continue;
            }
            if c == ',' || c == '.' {
                out.push('.'); // decimal separator
                i += 1;
                continue;
            }
        }
        if c.is_alphanumeric() || c == '.' || c == '%' {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
        i += 1;
    }
    out.trim().to_string()
}

/// Significant numbers in a text (normalised form): ≥ 2 digits, not a plausible year.
pub fn numbers(s: &str) -> Vec<String> {
    let n = normalise(s);
    n.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|t| t.trim_matches('.'))
        .filter(|t| t.chars().filter(|c| c.is_ascii_digit()).count() >= 2)
        .filter(|t| !(t.len() == 4 && !t.contains('.') && (t.starts_with("19") || t.starts_with("20"))))
        .map(str::to_string)
        .collect()
}

/// Number present as a whole token in normalised text.
pub(crate) fn has_number(text: &str, num: &str) -> bool {
    let mut start = 0;
    while let Some(p) = text[start..].find(num) {
        let a = start + p;
        let e = a + num.len();
        let before = text[..a].chars().last();
        let after = text[e..].chars().next();
        let ok_b = before.is_none_or(|c| !c.is_ascii_digit() && c != '.');
        let ok_a = after.is_none_or(|c| !c.is_ascii_digit()) && !text[e..].starts_with(|c: char| c == '.' && text[e + 1..].starts_with(|d: char| d.is_ascii_digit()));
        if ok_b && ok_a {
            return true;
        }
        start = e;
    }
    false
}

pub(crate) fn quote_found(page: &str, quote: &str) -> bool {
    let q = normalise(quote);
    if q.len() < 12 {
        return false;
    }
    if page.contains(&q) {
        return true;
    }
    let nums = numbers(quote);
    let words: Vec<&str> = q.split(' ').filter(|w| w.chars().count() >= 5 && !w.chars().any(|c| c.is_ascii_digit())).collect();
    let hit = words.iter().filter(|w| page.contains(**w)).count();
    nums.iter().all(|n| has_number(page, n)) && !words.is_empty() && hit as f64 >= 0.6 * words.len() as f64 && !nums.is_empty()
}

/// Our own confidence from the model's checklist and the source facts (v3+); None for v2.
pub fn rubric(res: &Value) -> Option<i64> {
    let cl = res.get("checklist")?;
    // "nicht prüfbar" states missing evidence; a confidence in the verdict is not meaningful there.
    if res["verdict"] == "nicht prüfbar" {
        return None;
    }
    let srcs = res["sources"].as_array().cloned().unwrap_or_default();
    let tier_score = |t: &str| match t { "amtlich" => 80, "wissenschaftlich" => 70, "etablierte Medien" => 55, _ => 30 };
    let best = srcs.iter().map(|s| tier_score(s["tier"].as_str().unwrap_or(""))).max().unwrap_or(20);
    let mut c = best;
    if srcs.iter().any(|s| s["read"] == "volltext" && tier_score(s["tier"].as_str().unwrap_or("")) == best) {
        c += 10;
    } else {
        c -= 10;
    }
    if cl.get("source_period_ok").is_some() {
        // v4+: research quality only; the claim's own mismatch is the finding, not a weakness.
        c -= match cl["source_period_ok"].as_str() { Some("teilweise") => 15, Some("nein") => 30, _ => 0 };
        if cl["claim_ambiguous"] == true {
            c -= 10;
        }
    } else {
        // v3: time/definition match mixed research fit and the finding.
        c -= match cl["time_match"].as_str() { Some("teilweise") => 15, Some("nein") => 30, _ => 0 };
        c -= match cl["definition_match"].as_str() { Some("teilweise") => 15, Some("nein") => 30, _ => 0 };
    }
    if cl["derived"] == true {
        c -= 20;
    }
    if cl["independent_sources"].as_i64().unwrap_or(0) >= 2 {
        c += 5;
    }
    Some(c.clamp(5, 95) as i64)
}

/// Year (and full date if given) of a "published" string.
pub(crate) fn pub_date(s: &str) -> Option<String> {
    let d: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '-').collect();
    if d.len() >= 10 && d.as_bytes()[4] == b'-' {
        return Some(d[..10].to_string());
    }
    s.split(|c: char| !c.is_ascii_digit()).find(|t| t.len() == 4 && (t.starts_with("19") || t.starts_with("20"))).map(|y| format!("{y}-00-00"))
}

pub struct Summary {
    pub version: i64,
    pub n: usize,
    pub verdicts: Vec<(String, usize)>,
    pub model_conf: f64,
    pub rubric_conf: Option<f64>,
    pub audited_conf: f64,
    pub evidence_ok: f64,
    /// evidence found in a source NOT published after the speech date (the fair measure)
    pub evidence_pre: f64,
    pub value_found: f64,
    pub quotes_found: Option<f64>,
    pub sources_per_claim: f64,
    pub reachable: f64,
    pub pdf: f64,
    pub tier1_share: f64,
    /// share of sources the model says it read in full (v3+)
    pub fulltext: Option<f64>,
    /// claims with a verdict other than \"nicht prüfbar\" (confidence means are over these)
    pub judged: usize,
    pub post_date: f64,
    /// (bucket label, n, share with evidence) for model confidence buckets
    pub calib: Vec<(String, usize, f64)>,
}

/// Audit all suggestions of `model` (claude-cli/…) for the given versions (restricted to `keys`).
pub fn audit(conn: &Connection, model: &str, versions: &[i64], keys: Option<&std::collections::HashSet<String>>) -> Result<Vec<Summary>> {
    conn.execute_batch(SCHEMA)?;
    let _ = conn.execute("ALTER TABLE claim_check ADD COLUMN raw TEXT", []); // older tables (v2) lack it
    // speech date per claim key
    let date_of = |key: &str| -> Option<String> {
        let sid = key.split('#').next()?;
        conn.query_row("SELECT date FROM speech WHERE id = ?1", [sid], |r| r.get(0)).ok()
    };
    let mut out = Vec::new();
    for &version in versions {
        let mut st = conn.prepare("SELECT claim_key, verdict, value, sources, confidence, COALESCE(raw, '') FROM claim_check WHERE model = ?1 AND version = ?2")?;
        let rows: Vec<(String, String, String, String, Option<i64>, String)> = st
            .query_map(params![model, version], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default(), r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let rows: Vec<_> = rows.into_iter().filter(|r| keys.is_none_or(|k| k.contains(&r.0))).collect();
        let mut verdicts: HashMap<String, usize> = HashMap::new();
        let (mut sum_model, mut sum_rubric, mut n_rubric, mut sum_aud, mut judged) = (0.0, 0.0, 0usize, 0.0, 0usize);
        let (mut n_read, mut n_full) = (0usize, 0usize);
        let (mut ev, mut vf, mut nq, mut qf, mut nsrc, mut reach, mut pdf, mut t1, mut post) = (0, 0, 0, 0, 0, 0, 0, 0, 0);
        let mut ev_pre = 0;
        let mut buckets: Vec<(&str, usize, usize)> = vec![("< 50 %", 0, 0), ("50–69 %", 0, 0), ("≥ 70 %", 0, 0)];
        for (key, verdict, value, sources, conf, raw) in &rows {
            *verdicts.entry(verdict.clone()).or_default() += 1;
            let srcs: Vec<Value> = serde_json::from_str(sources).unwrap_or_default();
            let raw_v: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
            let speech_date = date_of(key).unwrap_or_default();
            let value_nums = numbers(value);
            let (mut c_reach, mut c_pdf, mut c_post, mut c_vf, mut c_q, mut c_qf) = (0, 0, 0, false, 0, 0);
            let mut c_pre = false;
            for s in &srcs {
                let url = s["url"].as_str().unwrap_or("");
                let tier = s["tier"].as_str().unwrap_or("");
                if tier == "amtlich" {
                    t1 += 1;
                }
                if let Some(r) = s["read"].as_str() {
                    n_read += 1;
                    n_full += usize::from(r == "volltext");
                }
                let is_post = s["published"].as_str().and_then(pub_date).is_some_and(|d| {
                    !speech_date.is_empty() && (if d.ends_with("-00-00") { d[..4] > speech_date[..4] } else { d.as_str() > speech_date.as_str() })
                });
                c_post += usize::from(is_post);
                let (status, kind, text) = fetch(conn, url)?;
                if (200..400).contains(&status) {
                    c_reach += 1;
                }
                if kind == "pdf" {
                    c_pdf += 1;
                }
                if text.is_empty() {
                    continue;
                }
                let v_hit = tier != "sonstige" && value_nums.iter().any(|n| has_number(&text, n));
                c_vf |= v_hit;
                let mut q_hit = false;
                if let Some(q) = s["evidence_quote"].as_str().filter(|q| !q.trim().is_empty()) {
                    c_q += 1;
                    if quote_found(&text, q) {
                        c_qf += 1;
                        q_hit = tier != "sonstige";
                    }
                }
                c_pre |= (v_hit || q_hit) && !is_post;
            }
            // a quote counts as evidence only from a non-"sonstige" source
            let quote_ok = srcs.iter().any(|s| {
                s["tier"] != "sonstige"
                    && s["evidence_quote"].as_str().is_some_and(|q| !q.trim().is_empty())
                    && conn
                        .query_row("SELECT text FROM source_cache WHERE url = ?1", [s["url"].as_str().unwrap_or("")], |r| r.get::<_, String>(0))
                        .ok()
                        .is_some_and(|t| quote_found(&t, s["evidence_quote"].as_str().unwrap_or("")))
            });
            let evidence_any = c_vf || quote_ok;
            // Up to v8 only evidence from sources up to the speech date counts (cap + publication
            // gate). v9 judges truth for the reference period with today's data: later sources count.
            let evidence = if version >= 9 { evidence_any } else { c_pre };
            let rub = rubric(&raw_v);
            let mc = conf.unwrap_or(0);
            let mut aud = rub.map_or(mc, |r| r.min(mc));
            if !evidence && verdict != "nicht prüfbar" {
                aud = aud.min(50);
            }
            conn.execute(
                "INSERT OR REPLACE INTO claim_audit VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![key, model, version, srcs.len() as i64, c_reach, c_pdf, c_post as i64, c_vf, c_q, c_qf, evidence, conf, rub, aud],
            )?;
            if verdict != "nicht prüfbar" {
                judged += 1;
                sum_model += mc as f64;
                sum_aud += aud as f64;
                if let Some(r) = rub {
                    sum_rubric += r as f64;
                    n_rubric += 1;
                }
            }
            ev += usize::from(evidence_any);
            ev_pre += usize::from(c_pre);
            vf += usize::from(c_vf);
            nq += c_q;
            qf += c_qf;
            nsrc += srcs.len();
            reach += c_reach;
            pdf += c_pdf;
            post += c_post;
            if verdict != "nicht prüfbar" {
                let b = if mc < 50 { 0 } else if mc < 70 { 1 } else { 2 };
                buckets[b].1 += 1;
                buckets[b].2 += usize::from(evidence);
            }
        }
        let n = rows.len().max(1) as f64;
        let mut vs: Vec<(String, usize)> = verdicts.into_iter().collect();
        vs.sort_by(|a, b| b.1.cmp(&a.1));
        out.push(Summary {
            version,
            n: rows.len(),
            verdicts: vs,
            model_conf: sum_model / judged.max(1) as f64,
            rubric_conf: (n_rubric > 0).then(|| sum_rubric / n_rubric as f64),
            audited_conf: sum_aud / judged.max(1) as f64,
            judged,
            fulltext: (n_read > 0).then(|| n_full as f64 / n_read as f64),
            evidence_ok: ev as f64 / n,
            evidence_pre: ev_pre as f64 / n,
            value_found: vf as f64 / n,
            quotes_found: (nq > 0).then(|| qf as f64 / nq as f64),
            sources_per_claim: nsrc as f64 / n,
            reachable: reach as f64 / nsrc.max(1) as f64,
            pdf: pdf as f64 / nsrc.max(1) as f64,
            tier1_share: t1 as f64 / nsrc.max(1) as f64,
            post_date: post as f64 / nsrc.max(1) as f64,
            calib: buckets.into_iter().map(|(l, k, e)| (l.to_string(), k, if k > 0 { e as f64 / k as f64 } else { f64::NAN })).collect(),
        });
    }
    Ok(out)
}

pub fn to_json(s: &Summary) -> Value {
    serde_json::json!({
        "version": s.version, "n": s.n, "judged": s.judged,
        "verdicts": s.verdicts.iter().map(|(v, n)| serde_json::json!([v, n])).collect::<Vec<_>>(),
        "model_conf": s.model_conf, "rubric_conf": s.rubric_conf, "audited_conf": s.audited_conf,
        "evidence_any": s.evidence_ok, "evidence_pre": s.evidence_pre, "quotes_found": s.quotes_found,
        "sources_per_claim": s.sources_per_claim, "amtlich": s.tier1_share, "fulltext": s.fulltext,
        "post_date": s.post_date, "pdf": s.pdf,
    })
}

pub fn print(sums: &[Summary]) {
    let pct = |x: f64| if x.is_nan() { "–".to_string() } else { format!("{:.0} %", 100.0 * x) };
    for s in sums {
        println!("\ncheck v{} — {} claims", s.version, s.n);
        println!("  verdicts: {}", s.verdicts.iter().map(|(v, n)| format!("{v} {n}")).collect::<Vec<_>>().join(", "));
        println!(
            "  confidence over {} judged claims: model {:.0} %, rubric {}, audited {:.0} %",
            s.judged, s.model_conf, s.rubric_conf.map_or("–".into(), |r| format!("{r:.0} %")), s.audited_conf
        );
        println!(
            "  evidence found by audit: {} of claims, {} from sources up to the speech date (value in a fetched page {}, verbatim quotes found {})",
            pct(s.evidence_ok), pct(s.evidence_pre), pct(s.value_found), s.quotes_found.map_or("–".into(), pct)
        );
        println!(
            "  sources: {:.1} per claim, reachable {}, PDF {}, amtlich {}, read in full {}, published after the speech {}",
            s.sources_per_claim, pct(s.reachable), pct(s.pdf), pct(s.tier1_share), s.fulltext.map_or("–".into(), pct), pct(s.post_date)
        );
        println!(
            "  calibration (verdicts except 'nicht prüfbar'): {}",
            s.calib.iter().map(|(l, n, e)| format!("model conf {l}: n={n}, evidence {}", pct(*e))).collect::<Vec<_>>().join(" | ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_normalisation() {
        assert_eq!(normalise("2.381.326 Syrer"), "2381326 syrer");
        assert_eq!(normalise("43,5 Prozent"), "43.5 prozent");
        assert_eq!(normalise("1,000 people"), "1000 people");
        assert_eq!(numbers("Stand 2025: 7,4 Mio., 122,3 Punkte"), vec!["7.4", "122.3"]);
        assert!(has_number("es sind 43.5 % der haushalte", "43.5"));
        assert!(!has_number("es sind 143.5 %", "43.5"));
        assert!(!has_number("es sind 43.55 %", "43.5"));
    }

    #[test]
    fn quotes_and_html() {
        let page = normalise(&html_text("<html><script>x=1</script><p>Im September 2025 wurden <b>9.126</b> Erstanträge gestellt.</p></html>"));
        assert!(quote_found(&page, "Im September 2025 wurden 9.126 Erstanträge gestellt."));
        assert!(!quote_found(&page, "Im September 2025 wurden 19.126 Erstanträge gestellt."));
    }

    #[test]
    fn rubric_penalises_weak_evidence() {
        let strong = serde_json::json!({"verdict": "bestätigt", "sources": [{"tier": "amtlich", "read": "volltext"}],
            "checklist": {"time_match": "ja", "definition_match": "ja", "derived": false, "independent_sources": 2}});
        let weak = serde_json::json!({"verdict": "widerlegt", "sources": [{"tier": "sonstige", "read": "ausschnitt"}],
            "checklist": {"time_match": "teilweise", "definition_match": "ja", "derived": true, "independent_sources": 1}});
        assert_eq!(rubric(&strong), Some(95));
        assert_eq!(rubric(&weak), Some(5));
        // v4: an "ungenau" verdict with a fitting official source read in full is not penalised.
        let v4 = serde_json::json!({"verdict": "ungenau", "sources": [{"tier": "amtlich", "read": "volltext"}],
            "checklist": {"source_period_ok": "ja", "claim_ambiguous": false, "derived": false, "independent_sources": 1}});
        assert_eq!(rubric(&v4), Some(90));
        assert_eq!(rubric(&serde_json::json!({"verdict": "nicht prüfbar", "sources": [], "checklist": {}})), None);
        assert_eq!(rubric(&serde_json::json!({"verdict": "bestätigt", "sources": []})), None);
    }
}

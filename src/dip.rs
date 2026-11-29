//! DIP API client (search.dip.bundestag.de) and protocol downloads.
//!
//! API key resolution ("public key with automated updates"):
//! 1. env `DIP_API_KEY`
//! 2. cached key in `<data-dir>/dip_api_key.txt`
//! 3. the current public key, extracted from the official OpenAPI spec (its ApiKeyHeader
//!    example is the published public key, cf. https://dip.bundestag.de/über-dip/hilfe/api)
//!
//! On HTTP 401 a non-env key is refreshed from the spec once and the request retried.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use ureq::Agent;

const API_BASE: &str = "https://search.dip.bundestag.de/api/v1";
const OPENAPI_URL: &str = "https://search.dip.bundestag.de/api/v1/openapi.yaml";
const HELP_URL: &str = "https://dip.bundestag.de/%C3%BCber-dip/hilfe/api";
const KEY_FILE: &str = "dip_api_key.txt";
const MAX_BODY: u64 = 200 * 1024 * 1024;

pub fn agent() -> Agent {
    Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .build()
        .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeySource {
    Env,
    Cache,
    OpenApi,
}

pub struct Dip {
    agent: Agent,
    key: String,
    source: KeySource,
    cache: PathBuf,
}

/// A DIP API key is 42 chars: 7 alphanumerics, '.', 34 alphanumerics.
pub fn find_key(text: &str) -> Option<&str> {
    let b = text.as_bytes();
    (0..b.len().saturating_sub(41)).find_map(|i| {
        let w = &b[i..i + 42];
        let ok = w[7] == b'.'
            && w[..7].iter().all(u8::is_ascii_alphanumeric)
            && w[8..].iter().all(u8::is_ascii_alphanumeric)
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric())
            && b.get(i + 42).is_none_or(|c| !c.is_ascii_alphanumeric());
        ok.then(|| &text[i..i + 42])
    })
}

fn key_from_openapi(agent: &Agent) -> Result<String> {
    let mut resp = agent.get(OPENAPI_URL).call().context("fetching DIP OpenAPI spec")?;
    if resp.status() != 200 {
        bail!("OpenAPI spec returned HTTP {}", resp.status());
    }
    let spec = resp.body_mut().read_to_string()?;
    // Prefer the key in the ApiKeyHeader example ("ApiKey <key>").
    let anchor = spec.find("ApiKey ").map_or(0, |i| i);
    find_key(&spec[anchor..])
        .or_else(|| find_key(&spec))
        .map(str::to_string)
        .ok_or_else(|| anyhow!("no API key found in {OPENAPI_URL}"))
}

impl Dip {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let agent = agent();
        let cache = data_dir.join(KEY_FILE);
        if let Ok(k) = std::env::var("DIP_API_KEY")
            && !k.trim().is_empty()
        {
            return Ok(Dip { agent, key: k.trim().to_string(), source: KeySource::Env, cache });
        }
        if let Ok(k) = std::fs::read_to_string(&cache)
            && let Some(k) = find_key(k.trim())
        {
            return Ok(Dip { agent, key: k.to_string(), source: KeySource::Cache, cache });
        }
        let mut dip = Dip { agent, key: String::new(), source: KeySource::OpenApi, cache };
        dip.refresh_key()?;
        Ok(dip)
    }

    fn refresh_key(&mut self) -> Result<()> {
        let k = key_from_openapi(&self.agent)?;
        eprintln!("using public DIP API key from the OpenAPI spec ({}…)", &k[..7]);
        if let Some(dir) = self.cache.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&self.cache, format!("{k}\n"))?;
        self.key = k;
        self.source = KeySource::OpenApi;
        Ok(())
    }

    /// GET a JSON endpoint; refreshes a non-env key once on 401.
    fn get_json(&mut self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        for attempt in 0..3 {
            let mut req = self
                .agent
                .get(format!("{API_BASE}{path}"))
                .header("Authorization", format!("ApiKey {}", self.key))
                .query("format", "json");
            for (k, v) in query {
                req = req.query(*k, v);
            }
            let mut resp = req.call().with_context(|| format!("GET {path}"))?;
            match resp.status().as_u16() {
                200 => {
                    let body = resp.body_mut().with_config().limit(MAX_BODY).read_to_string()?;
                    return Ok(serde_json::from_str(&body)?);
                }
                401 if attempt == 0 && self.source != KeySource::Env => {
                    eprintln!("DIP API key rejected (401); refreshing public key");
                    self.refresh_key()?;
                }
                401 => bail!(
                    "DIP API key rejected (401). The public key may have been rotated: check {HELP_URL} \
                     and set DIP_API_KEY, or delete {} to re-fetch it",
                    self.cache.display()
                ),
                429 | 500..=599 if attempt < 2 => {
                    std::thread::sleep(Duration::from_secs(5 * (attempt + 1) as u64));
                }
                s => bail!("GET {path}: HTTP {s}"),
            }
        }
        bail!("GET {path}: giving up after retries")
    }

    /// All Bundestag plenary protocols of a Wahlperiode (cursor paging).
    pub fn list_protocols(&mut self, wp: u16) -> Result<Vec<ProtocolMeta>> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut q = vec![
                ("f.zuordnung", "BT".to_string()),
                ("f.wahlperiode", wp.to_string()),
            ];
            if let Some(c) = &cursor {
                q.push(("cursor", c.clone()));
            }
            let v = self.get_json("/plenarprotokoll", &q)?;
            let docs = v["documents"].as_array().cloned().unwrap_or_default();
            for d in &docs {
                if let Some(m) = ProtocolMeta::from_json(d) {
                    out.push(m);
                }
            }
            let next = v["cursor"].as_str().map(str::to_string);
            if docs.is_empty() || next.is_none() || next == cursor {
                break;
            }
            cursor = next;
        }
        out.sort_by_key(|m| m.session);
        out.dedup_by_key(|m| m.session);
        Ok(out)
    }
}

#[derive(Debug, Clone)]
pub struct ProtocolMeta {
    pub dip_id: String,
    pub wahlperiode: u16,
    pub session: u32,
    pub date: Option<String>,
    pub updated: Option<String>,
    pub pdf_url: Option<String>,
}

impl ProtocolMeta {
    fn from_json(d: &Value) -> Option<Self> {
        let nr = d["dokumentnummer"].as_str()?; // "21/113"
        let (wp, session) = nr.split_once('/')?;
        Some(ProtocolMeta {
            dip_id: d["id"].as_str().unwrap_or_default().to_string(),
            wahlperiode: wp.trim().parse().ok()?,
            session: session.trim().parse().ok()?,
            date: d["datum"].as_str().map(str::to_string),
            updated: d["aktualisiert"].as_str().map(str::to_string),
            pdf_url: d["fundstelle"]["pdf_url"].as_str().map(str::to_string),
        })
    }

    pub fn xml_url(&self) -> String {
        xml_url(self.wahlperiode, self.session)
    }
}

pub fn xml_url(wp: u16, session: u32) -> String {
    format!("https://dserver.bundestag.de/btp/{wp:02}/{wp:02}{session:03}.xml")
}

/// Download a file; `Ok(None)` on 404 (e.g. XML not yet published).
/// Note: structured XML exists from WP 18 on dserver (the Open Data page only lists WP 19+).
pub fn download(agent: &Agent, url: &str) -> Result<Option<Vec<u8>>> {
    for attempt in 0..3u64 {
        let mut resp = agent.get(url).call().with_context(|| format!("GET {url}"))?;
        match resp.status().as_u16() {
            200 => return Ok(Some(resp.body_mut().with_config().limit(MAX_BODY).read_to_vec()?)),
            404 => return Ok(None),
            429 | 500..=599 if attempt < 2 => std::thread::sleep(Duration::from_secs(5 * (attempt + 1))),
            s => bail!("GET {url}: HTTP {s}"),
        }
    }
    bail!("GET {url}: giving up after retries")
}

/// Stable content fingerprint for change detection (not cryptographic).
pub fn fingerprint(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{}:{h:016x}", bytes.len())
}

/// Per-WP protocol archives (`ppNN.zip`) for older Wahlperioden, from the Open Data page.
/// Paged (10 entries per page, `offset`), so we page until a page adds nothing new.
const ARCHIVE_LIST_URL: &str =
    "https://www.bundestag.de/ajax/filterlist/de/services/opendata/488214-488214?noFilterSet=true";

pub fn archive_urls(agent: &Agent) -> Result<Vec<(u16, String)>> {
    let mut out: Vec<(u16, String)> = Vec::new();
    for page in 0..20 {
        let url = format!("{ARCHIVE_LIST_URL}&offset={}", page * 10);
        let mut resp = agent.get(&url).call().context("fetching Open Data archive list")?;
        if resp.status() != 200 {
            bail!("archive list: HTTP {}", resp.status());
        }
        let html = resp.body_mut().read_to_string()?;
        let before = out.len();
        out.extend(archive_links(&html));
        out.sort();
        out.dedup();
        if out.len() == before {
            break;
        }
    }
    Ok(out)
}

fn archive_links(html: &str) -> Vec<(u16, String)> {
    let mut out = Vec::new();
    for part in html.split("href=\"").skip(1) {
        let Some(url) = part.split('"').next() else { continue };
        let Some(name) = url.rsplit('/').next() else { continue };
        if let Some(n) = name.strip_prefix("pp").and_then(|r| r.strip_suffix(".zip"))
            && let Ok(wp) = n.parse::<u16>()
        {
            let url = if url.starts_with("http") {
                url.to_string()
            } else {
                format!("https://www.bundestag.de{url}")
            };
            out.push((wp, url));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_key() {
        let spec = "description: \"Beispiel: *ApiKey R2BZaee.DjdCyihKZMf8AOjtScubP2EVydegzjmBIQ*\\n\"";
        assert_eq!(find_key(spec), Some("R2BZaee.DjdCyihKZMf8AOjtScubP2EVydegzjmBIQ"));
        assert_eq!(find_key("no key here"), None);
        assert_eq!(find_key("xR2BZaee.DjdCyihKZMf8AOjtScubP2EVydegzjmBIQ"), None);
    }

    #[test]
    fn xml_urls() {
        assert_eq!(xml_url(21, 50), "https://dserver.bundestag.de/btp/21/21050.xml");
        assert_eq!(xml_url(19, 1), "https://dserver.bundestag.de/btp/19/19001.xml");
    }

    #[test]
    fn parses_meta() {
        let v: Value = serde_json::from_str(
            r#"{"id":"5833","dokumentnummer":"21/113","datum":"2026-11-27",
                "aktualisiert":"2026-11-23T11:38:26+01:00",
                "fundstelle":{"pdf_url":"https://dserver.bundestag.de/btp/21/21113.pdf"}}"#,
        )
        .unwrap();
        let m = ProtocolMeta::from_json(&v).unwrap();
        assert_eq!((m.wahlperiode, m.session), (21, 113));
        assert_eq!(m.xml_url(), "https://dserver.bundestag.de/btp/21/21113.xml");
    }

    #[test]
    fn fingerprint_stable() {
        assert_eq!(fingerprint(b""), "0:cbf29ce484222325");
        assert_ne!(fingerprint(b"a"), fingerprint(b"b"));
    }
}

//! OpenRouter chat client for slow, unattended labelling jobs (free models by default).
//!
//! Design goal: a job started once **eventually completes**, however slow the model and however
//! tight the rate limits. So the client
//! - paces requests (`min_interval`, default 4 s ≈ 15/min, below OpenRouter's 20/min free limit),
//! - on HTTP 429 sleeps until the limit resets (`Retry-After` or `X-RateLimit-Reset`; daily
//!   free-model quotas can mean waiting for hours) and never gives up on rate limits,
//! - retries transient failures (timeouts, 5xx, provider errors inside a 200, empty replies)
//!   with exponential backoff up to `max_attempts`,
//! - fails fast only on configuration errors (401 bad key, 402 no credits, 400/404 bad model).
//!
//! Key: env `OPENROUTER_API_KEY`, else `<data-dir>/openrouter_api_key.txt`.
//! Base URL: env `OPENROUTER_BASE_URL` (default https://openrouter.ai/api/v1) — used for tests.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ureq::Agent;

/// Free default model (NVIDIA Nemotron 3 Ultra). Override with `--model` or `BTVOCAB_LLM_MODEL`.
pub const DEFAULT_MODEL: &str = "nvidia/nemotron-3-ultra-550b-a55b:free";
const DEFAULT_BASE: &str = "https://openrouter.ai/api/v1";
const KEY_FILE: &str = "openrouter_api_key.txt";
const MAX_BODY: u64 = 16 * 1024 * 1024;

static DATA_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
const MODEL_FILE: &str = "llm_model.txt";

/// Called once by `main` so the default model can be read from `<data-dir>/llm_model.txt`.
pub fn set_data_dir(dir: &Path) {
    let _ = DATA_DIR.set(dir.to_path_buf());
}

/// The model whose labels are used and published: env `BTVOCAB_LLM_MODEL`, else
/// `<data-dir>/llm_model.txt`, else the free Nemotron default.
pub fn default_model() -> String {
    if let Ok(m) = std::env::var("BTVOCAB_LLM_MODEL")
        && !m.trim().is_empty()
    {
        return m.trim().to_string();
    }
    DATA_DIR
        .get()
        .and_then(|d| std::fs::read_to_string(d.join(MODEL_FILE)).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string())
}

#[derive(Debug, Clone)]
pub struct Config {
    pub min_interval: Duration,
    /// Attempts per request for non-rate-limit failures.
    pub max_attempts: u32,
    pub max_tokens: u32,
    /// OpenRouter `reasoning.effort` for reasoning models ("low" keeps free models fast).
    pub reasoning_effort: Option<String>,
    /// Per-request timeout (free reasoning models can take minutes).
    pub timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_interval: Duration::from_secs(4),
            max_attempts: 8,
            max_tokens: 16_000,
            reasoning_effort: Some("low".into()),
            timeout: Duration::from_secs(600),
        }
    }
}

/// Configuration errors (bad key, model needs credits, unknown model): retrying cannot help.
#[derive(Debug)]
pub struct Fatal(pub String);
impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Fatal {}

pub struct Reply {
    pub content: String,
    /// Duration of the successful request (excluding rate-limit waits and retries).
    pub seconds: f64,
    pub prompt_tokens: u64,
    /// Includes hidden reasoning tokens (billed as output).
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    /// Exact charge in $ as reported by OpenRouter (`usage.cost`), when present.
    pub cost: Option<f64>,
}

pub struct Client {
    agent: Agent,
    key: String,
    base: String,
    cfg: Config,
    last: Option<Instant>,
}

pub fn api_key(data_dir: &Path) -> Result<String> {
    if let Ok(k) = std::env::var("OPENROUTER_API_KEY")
        && !k.trim().is_empty()
    {
        return Ok(k.trim().to_string());
    }
    let p = data_dir.join(KEY_FILE);
    match std::fs::read_to_string(&p) {
        Ok(k) if !k.trim().is_empty() => Ok(k.trim().to_string()),
        _ => bail!(
            "no OpenRouter API key: set OPENROUTER_API_KEY or put the key into {} \
             (create one at https://openrouter.ai/settings/keys; free models need a key too)",
            p.display()
        ),
    }
}

/// Seconds to wait after a 429: `Retry-After` (seconds), else `X-RateLimit-Reset` (epoch ms).
pub fn rate_limit_wait(retry_after: Option<&str>, reset_ms: Option<&str>, now_ms: u128) -> Option<u64> {
    if let Some(s) = retry_after.and_then(|v| v.trim().parse::<f64>().ok()) {
        return Some(s.ceil().max(1.0) as u64);
    }
    let reset: u128 = reset_ms?.trim().parse().ok()?;
    Some((reset.saturating_sub(now_ms) / 1000 + 1) as u64)
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn log_wait(what: &str, secs: u64) {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    eprintln!(
        "  {what}: waiting {}{}s (until ~{})",
        if h > 0 { format!("{h}h ") } else { String::new() },
        if h > 0 || m > 0 { format!("{m}m ") } else { String::new() } + &(secs % 60).to_string(),
        crate::fetch::now_iso_after(secs)
    );
}

impl Client {
    pub fn new(data_dir: &Path, cfg: Config) -> Result<Self> {
        let agent = Agent::config_builder()
            .timeout_global(Some(cfg.timeout))
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Self {
            agent,
            key: api_key(data_dir)?,
            base: std::env::var("OPENROUTER_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE.into()),
            cfg,
            last: None,
        })
    }

    fn pace(&mut self) {
        if let Some(t) = self.last {
            let e = t.elapsed();
            if e < self.cfg.min_interval {
                std::thread::sleep(self.cfg.min_interval - e);
            }
        }
        self.last = Some(Instant::now());
    }

    /// One chat completion (temperature 0). Blocks through rate limits; errors only after
    /// `max_attempts` transient failures or on configuration errors.
    pub fn chat(&mut self, model: &str, system: &str, user: &str) -> Result<Reply> {
        let mut body = json!({
            "model": model,
            "temperature": 0,
            "max_tokens": self.cfg.max_tokens,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
        });
        if let Some(e) = &self.cfg.reasoning_effort {
            body["reasoning"] = json!({"effort": e, "exclude": true});
        }
        // Ask OpenRouter to report the exact charge per request (usage accounting).
        body["usage"] = json!({"include": true});
        let url = format!("{}/chat/completions", self.base);
        let mut failures = 0u32;
        let mut rate_limited = 0u32;
        loop {
            self.pace();
            let fail = |failures: &mut u32, why: String| -> Result<()> {
                *failures += 1;
                if *failures >= self.cfg.max_attempts {
                    bail!("{why} (gave up after {failures} attempts)");
                }
                let secs = (10u64 << (*failures - 1).min(6)).min(600);
                eprintln!("  {why}; retry {failures}/{} in {secs}s", self.cfg.max_attempts);
                std::thread::sleep(Duration::from_secs(secs));
                Ok(())
            };
            let t0 = Instant::now();
            let resp = self
                .agent
                .post(&url)
                .header("Authorization", format!("Bearer {}", self.key))
                .header("Content-Type", "application/json")
                .send(body.to_string().as_bytes());
            let mut resp = match resp {
                Ok(r) => r,
                Err(e) => {
                    fail(&mut failures, format!("request error: {e}"))?;
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let header = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
            let (retry_after, reset) = (header("retry-after"), header("x-ratelimit-reset"));
            let text = resp.body_mut().with_config().limit(MAX_BODY).read_to_string().unwrap_or_default();
            let seconds = t0.elapsed().as_secs_f64();
            match status {
                200 => {}
                429 => {
                    rate_limited += 1;
                    let daily = text.contains("per-day") || text.contains("per day");
                    let wait = rate_limit_wait(retry_after.as_deref(), reset.as_deref(), now_ms())
                        .unwrap_or_else(|| (30u64 << rate_limited.min(7)).min(3600));
                    log_wait(if daily { "daily free-model quota reached" } else { "rate limited (429)" }, wait);
                    std::thread::sleep(Duration::from_secs(wait));
                    continue;
                }
                401 => return Err(Fatal(format!("OpenRouter rejected the API key (401): {}", snippet(&text))).into()),
                402 => return Err(Fatal(format!("OpenRouter: payment required (402) — model {model} needs credits: {}", snippet(&text))).into()),
                400 | 404 => return Err(Fatal(format!("OpenRouter: HTTP {status} for model {model}: {}", snippet(&text))).into()),
                s => {
                    fail(&mut failures, format!("HTTP {s}: {}", snippet(&text)))?;
                    continue;
                }
            }
            let v: Value = match serde_json::from_str(&text) {
                Ok(v) => v,
                Err(e) => {
                    fail(&mut failures, format!("invalid JSON from API: {e}"))?;
                    continue;
                }
            };
            if let Some(err) = v.get("error") {
                // Provider errors can arrive with status 200; a 429 code inside means rate limit.
                if err.get("code").and_then(Value::as_u64) == Some(429) {
                    rate_limited += 1;
                    let wait = (30u64 << rate_limited.min(7)).min(3600);
                    log_wait("provider rate limit", wait);
                    std::thread::sleep(Duration::from_secs(wait));
                } else {
                    fail(&mut failures, format!("provider error: {}", snippet(&err.to_string())))?;
                }
                continue;
            }
            let content = v["choices"][0]["message"]["content"].as_str().unwrap_or("").trim().to_string();
            if v["choices"][0]["finish_reason"].as_str() == Some("length") && !content.is_empty() {
                // Truncated by max_tokens: the caller may still salvage complete JSON objects.
                eprintln!("  reply truncated at max_tokens ({} output tokens)", v["usage"]["completion_tokens"]);
            }
            if content.is_empty() {
                let fr = v["choices"][0]["finish_reason"].as_str().unwrap_or("?").to_string();
                fail(&mut failures, format!("empty reply (finish_reason {fr})"))?;
                continue;
            }
            return Ok(Reply {
                content,
                seconds,
                prompt_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                completion_tokens: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usage"]["completion_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0),
                cost: v["usage"]["cost"].as_f64(),
            });
        }
    }
}

fn snippet(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 300 { format!("{}…", s.chars().take(300).collect::<String>()) } else { s.to_string() }
}

/// Extract the JSON value from a model reply: strips code fences and prose around the outermost
/// `[...]` or `{...}`.
pub fn extract_json(reply: &str) -> Result<Value> {
    let start = reply.find(['[', '{']).context("no JSON in reply")?;
    let open = reply.as_bytes()[start];
    let close = if open == b'[' { ']' } else { '}' };
    let end = reply.rfind(close).context("unterminated JSON in reply")?;
    serde_json::from_str(&reply[start..=end]).with_context(|| format!("invalid JSON: {}", snippet(reply)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_from_headers() {
        assert_eq!(rate_limit_wait(Some("17"), None, 0), Some(17));
        assert_eq!(rate_limit_wait(Some("0.2"), None, 0), Some(1));
        assert_eq!(rate_limit_wait(None, Some("61000"), 1_000), Some(61));
        assert_eq!(rate_limit_wait(None, Some("500"), 1_000), Some(1));
        assert_eq!(rate_limit_wait(None, None, 0), None);
    }

    #[test]
    fn json_from_prose() {
        let v = extract_json("Sure!\n```json\n[{\"id\": 1, \"topic\": 16}]\n```").unwrap();
        assert_eq!(v[0]["topic"], 16);
        assert!(extract_json("no json here").is_err());
    }
}

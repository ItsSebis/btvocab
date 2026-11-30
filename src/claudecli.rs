//! LLM backend via the Claude Code CLI in headless mode (`claude -p`), so labelling runs on the
//! user's Claude subscription instead of per-token API billing.
//!
//! Isolation: runs in an empty working directory (`<data-dir>/claude-cli/`) with our own system
//! prompt (replaces Claude Code's), no built-in tools unless asked (`--tools ""`), no MCP servers,
//! no settings, no saved session. `--bare` cannot be used: it disables subscription (OAuth) login.
//! Structured output via `--json-schema` → `structured_output` in the JSON result.
//!
//! Usage numbers come from the CLI's JSON result: `total_cost_usd` is the API list-price
//! equivalent (on a subscription nothing is billed per call, but usage counts against its limits).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// A subscription usage limit was hit ("You've hit your 5-hour limit · resets 11:10am (UTC)").
/// Returned inside `anyhow::Error`; callers that care use `limit_hit(&err)`.
#[derive(Debug, Clone, PartialEq)]
pub struct LimitHit {
    pub message: String,
    /// The reset time as the CLI prints it ("11:10am (UTC)"), if any.
    pub reset: Option<String>,
}

impl std::fmt::Display for LimitHit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "claude usage limit: {}", self.message)
    }
}
impl std::error::Error for LimitHit {}

/// Parse a usage-limit message out of CLI output, if there is one.
pub fn parse_limit(text: &str) -> Option<LimitHit> {
    let lower = text.to_lowercase();
    let i = lower.find("hit your")?;
    lower[i..].find("limit")?;
    // The message is the line containing "hit your".
    let start = text[..i].rfind('\n').map_or(0, |p| p + 1);
    let end = text[i..].find('\n').map_or(text.len(), |p| i + p);
    let message = text[start..end].trim().trim_matches('"').to_string();
    let reset = lower[i..].find("resets").map(|p| {
        let from = i + p + "resets".len();
        text[from..end].trim().trim_matches('"').to_string()
    }).filter(|r| !r.is_empty());
    Some(LimitHit { message, reset })
}

/// The usage-limit hit inside an error from `run`, if that is what it is.
pub fn limit_hit(err: &anyhow::Error) -> Option<&LimitHit> {
    err.downcast_ref::<LimitHit>()
}

/// `claude --version` (for the night runner's log and a CLI-change guard).
pub fn version() -> Result<String> {
    let bin = std::env::var("BTVOCAB_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
    let out = Command::new(&bin).arg("--version").output().with_context(|| format!("cannot start `{bin}`"))?;
    anyhow::ensure!(out.status.success(), "`{bin} --version` failed");
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub struct CliReply {
    pub value: Value,
    /// All input tokens: uncached + cache creation + cache read.
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_equiv: f64,
    pub seconds: f64,
    pub turns: u64,
    /// Model ids the CLI reports having used (keys of `modelUsage`), comma-separated.
    pub model_ids: String,
}

pub struct CliCall<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub user: &'a str,
    pub schema: &'a str,
    /// Built-in tools to allow ("" = none), e.g. "WebSearch,WebFetch".
    pub tools: &'a str,
    pub timeout: Duration,
}

pub fn run(data_dir: &Path, c: &CliCall) -> Result<CliReply> {
    let work = data_dir.join("claude-cli");
    std::fs::create_dir_all(&work)?;
    let bin = std::env::var("BTVOCAB_CLAUDE_BIN").unwrap_or_else(|_| "claude".into());
    let t0 = Instant::now();
    let mut cmd = Command::new(&bin);
    cmd.current_dir(&work)
        .args(["-p", "--model", c.model, "--output-format", "json", "--system-prompt", c.system])
        .args(["--json-schema", c.schema, "--tools", c.tools])
        .args(["--strict-mcp-config", "--no-session-persistence", "--setting-sources", ""])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !c.tools.is_empty() {
        cmd.args(["--allowedTools", c.tools]);
    }
    let mut child = cmd.spawn().with_context(|| format!("cannot start `{bin}` (Claude Code CLI installed and logged in?)"))?;
    child.stdin.take().context("stdin")?.write_all(c.user.as_bytes())?;
    // Simple timeout: poll for completion.
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if t0.elapsed() > c.timeout {
            let _ = child.kill();
            bail!("claude -p timed out after {:?}", c.timeout);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = child.wait_with_output()?;
    let seconds = t0.elapsed().as_secs_f64();
    let text = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let v: Value = match serde_json::from_str(text.trim()) {
        Ok(v) => v,
        Err(_) => {
            if let Some(l) = parse_limit(&text).or_else(|| parse_limit(&stderr)) {
                return Err(l.into());
            }
            serde_json::from_str::<Value>(text.trim()).with_context(|| {
                format!("claude -p: no JSON result (exit {:?}): {} {}", out.status.code(), snippet(&text), snippet(&stderr))
            })?
        }
    };
    if v["is_error"] == true {
        if let Some(l) = v["result"].as_str().and_then(parse_limit) {
            return Err(l.into());
        }
    }
    if v["is_error"] == true || v["subtype"] != "success" {
        bail!("claude -p failed: {} {}", v["subtype"], snippet(&v["result"].to_string()));
    }
    let value = match &v["structured_output"] {
        Value::Null => crate::llm::extract_json(v["result"].as_str().unwrap_or(""))?,
        s => s.clone(),
    };
    let u = &v["usage"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    Ok(CliReply {
        value,
        input_tokens: n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens"),
        output_tokens: n("output_tokens"),
        cost_equiv: v["total_cost_usd"].as_f64().unwrap_or(0.0),
        seconds,
        turns: v["num_turns"].as_u64().unwrap_or(0),
        model_ids: v["modelUsage"].as_object().map(|m| m.keys().cloned().collect::<Vec<_>>().join(",")).unwrap_or_default(),
    })
}

fn snippet(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 300 { format!("{}…", s.chars().take(300).collect::<String>()) } else { s.to_string() }
}

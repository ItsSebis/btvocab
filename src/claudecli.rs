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


/// The `claude` binary: `BTVOCAB_CLAUDE_BIN`, else `claude` on PATH, else the usual per-user
/// install locations (systemd user units get a minimal PATH without ~/.local/bin).
pub fn claude_bin() -> String {
    if let Ok(b) = std::env::var("BTVOCAB_CLAUDE_BIN") {
        return b;
    }
    let on_path = std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("claude").is_file()));
    if !on_path {
        if let Some(home) = std::env::var_os("HOME") {
            let home = std::path::PathBuf::from(home);
            for c in [home.join(".local/bin/claude"), home.join(".claude/local/claude")] {
                if c.is_file() {
                    return c.to_string_lossy().into_owned();
                }
            }
        }
    }
    "claude".into()
}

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
#[allow(dead_code)] // used by the M4 runner
pub fn version() -> Result<String> {
    let bin = claude_bin();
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
    let bin = claude_bin();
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    /// Serialises tests that set process-global env vars.
    /// Shared by every test module that sets env vars (claims tests too).
    pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

    const FAKE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-claude.sh");
    const SCHEMA: &str = r#"{"type":"object"}"#;

    /// Takes the env lock, points the CLI at the fake script in `mode`, and clears the other knobs.
    fn fake_env(mode: &str) -> MutexGuard<'static, ()> {
        let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            std::env::set_var("BTVOCAB_CLAUDE_BIN", FAKE);
            std::env::set_var("FAKE_CLAUDE_MODE", mode);
            for k in ["FAKE_CLAUDE_OUTPUT", "FAKE_CLAUDE_COST", "FAKE_CLAUDE_SLEEP", "FAKE_CLAUDE_LOG"] {
                std::env::remove_var(k);
            }
        }
        guard
    }

    /// A fresh temp data dir, removed on drop.
    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("btvocab-claudecli-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            TempDir(d)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn call(timeout: Duration) -> CliCall<'static> {
        CliCall { model: "claude-haiku-5-5", system: "sys", user: "hello", schema: SCHEMA, tools: "", timeout }
    }

    #[test]
    fn parse_limit_observed_message() {
        let l = parse_limit("You've hit your 5-hour limit · resets 11:10am (UTC)").unwrap();
        assert_eq!(l.message, "You've hit your 5-hour limit · resets 11:10am (UTC)");
        assert_eq!(l.reset.as_deref(), Some("11:10am (UTC)"));
    }

    #[test]
    fn parse_limit_without_reset() {
        let l = parse_limit("You've hit your 5-hour limit").unwrap();
        assert_eq!(l.message, "You've hit your 5-hour limit");
        assert_eq!(l.reset, None);
    }

    #[test]
    fn parse_limit_weekly_variant() {
        let l = parse_limit("You've hit your weekly limit · resets Mon 9am (Europe/Berlin)").unwrap();
        assert_eq!(l.message, "You've hit your weekly limit · resets Mon 9am (Europe/Berlin)");
        assert_eq!(l.reset.as_deref(), Some("Mon 9am (Europe/Berlin)"));
    }

    #[test]
    fn parse_limit_unrelated_text_is_none() {
        assert_eq!(parse_limit("All 12 tests passed"), None);
        assert_eq!(parse_limit("You hit your head on the door"), None);
        assert_eq!(parse_limit(""), None);
    }

    #[test]
    fn parse_limit_multiline_takes_only_limit_line() {
        let text = "starting up\nYou've hit your 5-hour limit · resets 3am (Europe/Berlin)\nbye";
        let l = parse_limit(text).unwrap();
        assert_eq!(l.message, "You've hit your 5-hour limit · resets 3am (Europe/Berlin)");
        assert_eq!(l.reset.as_deref(), Some("3am (Europe/Berlin)"));
    }

    #[test]
    fn run_ok_parses_reply() {
        let _g = fake_env("ok");
        unsafe { std::env::set_var("FAKE_CLAUDE_COST", "0.25") };
        let dir = TempDir::new("ok");
        let r = run(&dir.0, &call(Duration::from_secs(20))).unwrap();
        assert_eq!(r.value, serde_json::json!({"claims": []}));
        assert_eq!(r.input_tokens, 150);
        assert_eq!(r.output_tokens, 50);
        assert!((r.cost_equiv - 0.25).abs() < 1e-9, "cost {}", r.cost_equiv);
        assert_eq!(r.turns, 1);
        assert_eq!(r.model_ids, "claude-haiku-5-5");
    }

    #[test]
    fn run_limit_json_is_limit_hit() {
        let _g = fake_env("limit");
        let dir = TempDir::new("limit");
        let err = run(&dir.0, &call(Duration::from_secs(20))).err().expect("should fail");
        let l = limit_hit(&err).expect("usage limit");
        assert_eq!(l.message, "You've hit your 5-hour limit · resets 11:10am (UTC)");
        assert_eq!(l.reset.as_deref(), Some("11:10am (UTC)"));
    }

    #[test]
    fn run_limit_text_is_limit_hit() {
        let _g = fake_env("limit-text");
        let dir = TempDir::new("limit-text");
        let err = run(&dir.0, &call(Duration::from_secs(20))).err().expect("should fail");
        let l = limit_hit(&err).expect("usage limit");
        assert_eq!(l.message, "You've hit your 5-hour limit · resets 3am (Europe/Berlin)");
        assert_eq!(l.reset.as_deref(), Some("3am (Europe/Berlin)"));
    }

    #[test]
    fn run_bad_json_is_plain_error() {
        let _g = fake_env("bad-json");
        let dir = TempDir::new("bad-json");
        let err = run(&dir.0, &call(Duration::from_secs(20))).err().expect("should fail");
        assert!(limit_hit(&err).is_none(), "must not be a limit: {err:#}");
        assert!(format!("{err:#}").contains("no JSON result"), "{err:#}");
    }

    #[test]
    fn run_api_error_is_plain_error() {
        let _g = fake_env("error");
        let dir = TempDir::new("error");
        let err = run(&dir.0, &call(Duration::from_secs(20))).err().expect("should fail");
        assert!(limit_hit(&err).is_none(), "must not be a limit: {err:#}");
        assert!(format!("{err:#}").contains("claude -p failed"), "{err:#}");
    }

    #[test]
    fn run_times_out_slow_cli() {
        let _g = fake_env("slow");
        unsafe { std::env::set_var("FAKE_CLAUDE_SLEEP", "5") };
        let dir = TempDir::new("slow");
        let err = run(&dir.0, &call(Duration::from_secs(1))).err().expect("should time out");
        assert!(format!("{err:#}").contains("timed out"), "{err:#}");
        assert!(limit_hit(&err).is_none());
    }

    #[test]
    fn version_reads_fake_cli() {
        let _g = fake_env("ok");
        assert_eq!(version().unwrap(), "9.9.9 (Claude Code)");
    }
}

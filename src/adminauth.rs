//! Password protection of the admin page (it listens on the local network).
//!
//! - The password is set on first access. To stop someone else on the network from setting it
//!   first, setup also needs a one-time code that the server prints to its console (journal)
//!   when no password exists yet.
//! - Stored as an Argon2id PHC string in `admin_auth` (database); `btvocab admin
//!   --reset-password` deletes it, so the next access sets a new one.
//! - Login gives a random session token in a cookie (HttpOnly, SameSite=Strict, 30 days);
//!   sessions live in memory, so a restart logs everyone out.
//! - After 5 wrong passwords or setup codes within 10 minutes, further attempts get 429 until
//!   the oldest failure is 10 minutes old.
//!
//! Plain HTTP: the password crosses the local network unencrypted — fine for a home LAN, not for
//! an untrusted one (use an SSH tunnel there).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const TABLE: &str = "CREATE TABLE IF NOT EXISTS admin_auth (id INTEGER PRIMARY KEY CHECK (id = 1), phc TEXT NOT NULL, set_at TEXT NOT NULL);";
pub const COOKIE: &str = "btv_admin";
const SESSION_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const MAX_FAILURES: usize = 5;
const FAILURE_WINDOW: Duration = Duration::from_secs(600);
pub const MIN_PASSWORD: usize = 10;

fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    use std::io::Read;
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).context("reading /dev/urandom")?;
    Ok(b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Constant-time string comparison (length is not secret here).
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn hash_password(pw: &str) -> Result<String> {
    let salt = SaltString::encode_b64(&random_bytes::<16>()?).map_err(|e| anyhow::anyhow!("salt: {e}"))?;
    Ok(Argon2::default().hash_password(pw.as_bytes(), &salt).map_err(|e| anyhow::anyhow!("hashing: {e}"))?.to_string())
}

pub fn verify_password(pw: &str, phc: &str) -> bool {
    PasswordHash::new(phc).is_ok_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
}

pub fn stored(conn: &Connection) -> Result<Option<String>> {
    conn.execute_batch(TABLE)?;
    Ok(conn.query_row("SELECT phc FROM admin_auth WHERE id = 1", [], |r| r.get(0)).optional()?)
}

pub fn reset(conn: &Connection) -> Result<bool> {
    conn.execute_batch(TABLE)?;
    Ok(conn.execute("DELETE FROM admin_auth", [])? > 0)
}

/// Session token from a `Cookie:` header.
pub fn cookie_token(header: Option<&str>) -> Option<&str> {
    header?.split(';').map(str::trim).find_map(|kv| kv.strip_prefix(COOKIE)?.strip_prefix('='))
}

pub struct Auth {
    /// One-time setup code, generated when no password is stored.
    setup_code: Option<String>,
    sessions: HashMap<String, Instant>,
    failures: Vec<Instant>,
}

/// Outcome of an auth route: response status, JSON body, and a `Set-Cookie` value.
pub struct AuthResp {
    pub code: u16,
    pub body: Value,
    pub set_cookie: Option<String>,
}

fn resp(code: u16, body: Value) -> AuthResp {
    AuthResp { code, body, set_cookie: None }
}

impl Auth {
    /// Prepare auth for the stored state; prints the setup code if no password is set yet.
    pub fn new(conn: &Connection) -> Result<Auth> {
        let mut a = Auth { setup_code: None, sessions: HashMap::new(), failures: Vec::new() };
        if stored(conn)?.is_none() {
            a.new_setup_code()?;
        }
        Ok(a)
    }

    fn new_setup_code(&mut self) -> Result<()> {
        // 8 characters from an alphabet without look-alikes (0/O, 1/l/I)
        const ABC: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let code: String = random_bytes::<8>()?.iter().map(|b| ABC[*b as usize % ABC.len()] as char).collect();
        eprintln!("admin page: no password set yet — first access sets it, with the setup code {}-{}", &code[..4], &code[4..]);
        self.setup_code = Some(code);
        Ok(())
    }

    fn locked(&mut self, now: Instant) -> bool {
        self.failures.retain(|t| now.duration_since(*t) < FAILURE_WINDOW);
        self.failures.len() >= MAX_FAILURES
    }

    fn new_session(&mut self, now: Instant) -> Result<String> {
        self.sessions.retain(|_, exp| *exp > now);
        let token = hex(&random_bytes::<32>()?);
        self.sessions.insert(token.clone(), now + SESSION_TTL);
        Ok(token)
    }

    fn cookie(token: &str) -> String {
        format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}", SESSION_TTL.as_secs())
    }

    pub fn logged_in(&self, token: Option<&str>, now: Instant) -> bool {
        token.is_some_and(|t| self.sessions.iter().any(|(k, exp)| ct_eq(k, t) && *exp > now))
    }

    /// Handle `/api/auth`, `/api/setup`, `/api/login`, `/api/logout`. None = not an auth route.
    pub fn route(&mut self, conn: &Connection, method: &str, path: &str, body: &str, token: Option<&str>, now: Instant) -> Option<AuthResp> {
        let r = match (method, path) {
            ("GET", "/api/auth") => Ok(resp(200, json!({"set": stored(conn).ok().flatten().is_some(), "logged_in": self.logged_in(token, now), "min_length": MIN_PASSWORD}))),
            ("POST", "/api/setup") => self.setup(conn, body, now),
            ("POST", "/api/login") => self.login(conn, body, now),
            ("POST", "/api/logout") => {
                if let Some(t) = token {
                    self.sessions.retain(|k, _| !ct_eq(k, t));
                }
                Ok(AuthResp { code: 200, body: json!({"ok": true}), set_cookie: Some(format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")) })
            }
            _ => return None,
        };
        Some(r.unwrap_or_else(|e| resp(500, json!({"error": format!("{e:#}")}))))
    }

    fn setup(&mut self, conn: &Connection, body: &str, now: Instant) -> Result<AuthResp> {
        if stored(conn)?.is_some() {
            return Ok(resp(409, json!({"error": "Passwort ist schon gesetzt – bitte anmelden."})));
        }
        if self.locked(now) {
            return Ok(resp(429, json!({"error": "Zu viele Fehlversuche – bitte 10 Minuten warten."})));
        }
        let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let (pw, code) = (v["password"].as_str().unwrap_or(""), v["code"].as_str().unwrap_or(""));
        let code: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase();
        if self.setup_code.is_none() {
            self.new_setup_code()?; // e.g. after `--reset-password` while the server was running
        }
        if !self.setup_code.as_deref().is_some_and(|c| ct_eq(c, &code)) {
            self.failures.push(now);
            return Ok(resp(403, json!({"error": "Einrichtungscode falsch (steht in der Konsole bzw. im Journal des Servers)."})));
        }
        if pw.chars().count() < MIN_PASSWORD {
            return Ok(resp(400, json!({"error": format!("Das Passwort braucht mindestens {MIN_PASSWORD} Zeichen.")})));
        }
        conn.execute(
            "INSERT INTO admin_auth (id, phc, set_at) VALUES (1, ?1, ?2)",
            params![hash_password(pw)?, crate::fetch::now_iso()],
        )?;
        self.setup_code = None;
        self.failures.clear();
        let token = self.new_session(now)?;
        eprintln!("admin page: password set");
        Ok(AuthResp { code: 200, body: json!({"ok": true}), set_cookie: Some(Self::cookie(&token)) })
    }

    fn login(&mut self, conn: &Connection, body: &str, now: Instant) -> Result<AuthResp> {
        let Some(phc) = stored(conn)? else { return Ok(resp(409, json!({"error": "Noch kein Passwort gesetzt."}))) };
        if self.locked(now) {
            return Ok(resp(429, json!({"error": "Zu viele Fehlversuche – bitte 10 Minuten warten."})));
        }
        let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        if !verify_password(v["password"].as_str().unwrap_or(""), &phc) {
            self.failures.push(now);
            return Ok(resp(403, json!({"error": "Passwort falsch."})));
        }
        let token = self.new_session(now)?;
        Ok(AuthResp { code: 200, body: json!({"ok": true}), set_cookie: Some(Self::cookie(&token)) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_of(r: &AuthResp) -> String {
        let c = r.set_cookie.as_deref().unwrap();
        cookie_token(Some(c.split(';').next().unwrap())).unwrap().to_string()
    }

    #[test]
    fn cookie_parsing() {
        assert_eq!(cookie_token(Some("a=1; btv_admin=abc; b=2")), Some("abc"));
        assert_eq!(cookie_token(Some("btv_adminx=abc")), None);
        assert_eq!(cookie_token(None), None);
    }

    #[test]
    fn setup_needs_code_then_login_and_lockout() {
        let c = Connection::open_in_memory().unwrap();
        let mut a = Auth::new(&c).unwrap();
        let code = a.setup_code.clone().unwrap();
        let t0 = Instant::now();
        // not logged in, no password yet
        let r = a.route(&c, "GET", "/api/auth", "", None, t0).unwrap();
        assert_eq!((r.body["set"].as_bool(), r.body["logged_in"].as_bool()), (Some(false), Some(false)));
        // wrong code / short password
        assert_eq!(a.route(&c, "POST", "/api/setup", r#"{"password":"langes-passwort","code":"XXXX-XXXX"}"#, None, t0).unwrap().code, 403);
        let body = json!({"password": "kurz", "code": format!("{}-{}", &code[..4], code[4..].to_lowercase())}).to_string();
        assert_eq!(a.route(&c, "POST", "/api/setup", &body, None, t0).unwrap().code, 400);
        // correct (code accepted with dash and lower case)
        let body = json!({"password": "langes-passwort", "code": format!("{}-{}", &code[..4], code[4..].to_lowercase())}).to_string();
        let r = a.route(&c, "POST", "/api/setup", &body, None, t0).unwrap();
        assert_eq!(r.code, 200);
        let tok = token_of(&r);
        assert!(a.logged_in(Some(&tok), t0));
        assert!(!a.logged_in(Some("nope"), t0));
        assert!(stored(&c).unwrap().unwrap().starts_with("$argon2id$"));
        // second setup refused
        assert_eq!(a.route(&c, "POST", "/api/setup", &body, None, t0).unwrap().code, 409);
        // logout ends the session
        a.route(&c, "POST", "/api/logout", "", Some(&tok), t0).unwrap();
        assert!(!a.logged_in(Some(&tok), t0));
        // login: wrong ×5 → locked even for the right password; after 10 min it works
        for _ in 0..5 {
            assert_eq!(a.route(&c, "POST", "/api/login", r#"{"password":"falsch"}"#, None, t0).unwrap().code, 403);
        }
        assert_eq!(a.route(&c, "POST", "/api/login", r#"{"password":"langes-passwort"}"#, None, t0).unwrap().code, 429);
        let later = t0 + Duration::from_secs(601);
        let r = a.route(&c, "POST", "/api/login", r#"{"password":"langes-passwort"}"#, None, later).unwrap();
        assert_eq!(r.code, 200);
        assert!(a.logged_in(Some(&token_of(&r)), later));
        // sessions expire
        assert!(!a.logged_in(Some(&token_of(&r)), later + SESSION_TTL));
        // reset → setup again
        assert!(reset(&c).unwrap());
        assert!(stored(&c).unwrap().is_none());
    }
}

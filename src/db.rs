//! SQLite storage: schema and connection setup.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::Connection;

pub const DB_FILE: &str = "btvocab.sqlite";

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS speech (
    id            TEXT PRIMARY KEY,      -- '<source prefix>:<rede_id>', e.g. 'zen:ID2010010000', 'xml:ID2010010000'
    rede_id       TEXT NOT NULL,         -- official speech id (same across sources)
    source        TEXT NOT NULL,         -- 'zenodo-<version>' | 'bt-xml'
    wahlperiode   INTEGER NOT NULL,
    session       INTEGER NOT NULL,
    date          TEXT NOT NULL,         -- ISO yyyy-mm-dd
    speaker_id    TEXT,                  -- Bundestag redner_id
    speaker_name  TEXT,
    fraktion      TEXT,                  -- as given by the source (NULL for government/Bundesrat speakers)
    party         TEXT,                  -- analysis group: fraktion, or inferred for role speakers
    party_inferred INTEGER NOT NULL DEFAULT 0,
    role          TEXT,                  -- rolle_lang (NULL for ordinary MPs)
    role_kind     TEXT,                  -- 'regierung' | 'bundesrat' | 'other' | NULL
    chair_suspect INTEGER NOT NULL DEFAULT 0, -- text probably contains chair (Präsidium) remarks
    top_id        TEXT,                  -- Tagesordnungspunkt id (XML only), e.g. 'Tagesordnungspunkt 5'
    top_title     TEXT,                  -- agenda item title text (XML only)
    text          TEXT NOT NULL,
    n_tokens_src  INTEGER
);
CREATE INDEX IF NOT EXISTS speech_wp ON speech(wahlperiode);
CREATE INDEX IF NOT EXISTS speech_rede ON speech(rede_id, source);

-- One row per plenary protocol known from DIP / downloaded.
CREATE TABLE IF NOT EXISTS protocol (
    wahlperiode   INTEGER NOT NULL,
    session       INTEGER NOT NULL,
    dip_id        TEXT,
    date          TEXT,
    dip_updated   TEXT,                  -- DIP 'aktualisiert' at discovery
    pdf_url       TEXT,
    xml_url       TEXT,
    xml_path      TEXT,                  -- relative to data dir
    xml_hash      TEXT,                  -- "<len>:<fnv1a64 hex>" for change detection
    fetched_at    TEXT,                  -- when the XML was downloaded
    fetched_updated TEXT,                -- dip_updated value at download time
    parsed_hash   TEXT,                  -- xml_hash at last successful parse
    status        TEXT,                  -- 'pending' | 'ok' | 'no_xml_yet' | 'error: …'
    PRIMARY KEY (wahlperiode, session)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS speech_speaker ON speech(speaker_id, wahlperiode);

CREATE TABLE IF NOT EXISTS comment (
    speech_id TEXT NOT NULL REFERENCES speech(id) ON DELETE CASCADE,
    seq       INTEGER NOT NULL,
    text      TEXT NOT NULL,
    PRIMARY KEY (speech_id, seq)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS quote (
    speech_id TEXT NOT NULL REFERENCES speech(id) ON DELETE CASCADE,
    seq       INTEGER NOT NULL,
    text      TEXT NOT NULL,
    PRIMARY KEY (speech_id, seq)
) WITHOUT ROWID;

-- Per-speech metrics. `version` = analyze::METRICS_VERSION; stale rows are recomputed.
CREATE TABLE IF NOT EXISTS metrics (
    speech_id        TEXT PRIMARY KEY REFERENCES speech(id) ON DELETE CASCADE,
    version          INTEGER NOT NULL,
    n_tokens         INTEGER NOT NULL,   -- word tokens (no numbers/punctuation)
    n_types          INTEGER NOT NULL,   -- distinct stems
    ttr              REAL,
    mtld             REAL,
    hdd              REAL,
    sentences        INTEGER,
    avg_sentence_len REAL,
    avg_word_len     REAL,
    avg_syllables    REAL,
    pct_long_words   REAL,
    pct_polysyllabic REAL,
    flesch_amstad    REAL,
    wstf1            REAL,
    -- style metrics (src/style.rs); added in place by `open` on older databases
    pct_function     REAL,
    wir_rate         REAL,
    sie_rate         REAL,
    question_rate    REAL,
    exclaim_rate     REAL,
    pct_rare         REAL                -- second pass, per WP (style::compute_rare)
) WITHOUT ROWID;

-- ed8 emotion rates per 1,000 tokens (src/emotion.rs). `version` = emotion::EMOTION_VERSION.
CREATE TABLE IF NOT EXISTS metrics_emotion (
    speech_id    TEXT PRIMARY KEY REFERENCES speech(id) ON DELETE CASCADE,
    version      INTEGER NOT NULL,
    n_tokens     INTEGER NOT NULL,
    anger REAL, fear REAL, disgust REAL, sadness REAL,
    joy REAL, enthusiasm REAL, pride REAL, hope REAL,
    emo_negative REAL, emo_positive REAL
) WITHOUT ROWID;

-- Fingerprint of each WP's speeches at the last rare-word pass.
CREATE TABLE IF NOT EXISTS rare_state (
    wahlperiode INTEGER PRIMARY KEY,
    fingerprint TEXT NOT NULL
);
"#;

/// Bump on incompatible schema changes. The DB is a rebuildable cache: an older schema is
/// dropped and recreated (re-run `import-zenodo` / `parse`; downloaded XML files are kept).
pub const SCHEMA_VERSION: i64 = 2;

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    // Transactions take the write lock at BEGIN: a deferred one that reads, then writes after
    // another process committed fails at once with SQLITE_BUSY_SNAPSHOT (517) — busy_timeout
    // cannot help there. Night runner, its worker threads, update.sh and the admin page write
    // concurrently.
    conn.set_transaction_behavior(rusqlite::TransactionBehavior::Immediate);
    // busy_timeout 5 min: the daily update (07:30, inside the night window) holds write locks for
    // longer than seconds (metrics recompute); a night job or check run must wait rather than lose
    // an already-paid LLM result to "database is locked".
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 300000;",
    )?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let has_tables: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table'",
        [],
        |r| r.get(0),
    )?;
    if has_tables && version != SCHEMA_VERSION {
        eprintln!(
            "database schema v{version} is outdated (current v{SCHEMA_VERSION}): rebuilding {} — re-run import-zenodo / parse",
            path.display()
        );
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS metrics; DROP TABLE IF EXISTS comment; DROP TABLE IF EXISTS quote;
             DROP TABLE IF EXISTS speech; DROP TABLE IF EXISTS protocol;
             PRAGMA foreign_keys = ON;",
        )?;
    }
    conn.execute_batch(SCHEMA)?;
    add_missing_columns(&conn)?;
    conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
    Ok(conn)
}

/// Columns added after schema v2 without a rebuild: (table, column, type).
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("metrics", "pct_function", "REAL"),
    ("metrics", "wir_rate", "REAL"),
    ("metrics", "sie_rate", "REAL"),
    ("metrics", "question_rate", "REAL"),
    ("metrics", "exclaim_rate", "REAL"),
    ("metrics", "pct_rare", "REAL"),
];

fn add_missing_columns(conn: &Connection) -> Result<()> {
    for (table, col, ty) in ADDED_COLUMNS {
        let exists: bool = conn.query_row(
            &format!("SELECT COUNT(*) > 0 FROM pragma_table_info('{table}') WHERE name = ?1"),
            [col],
            |r| r.get(0),
        )?;
        if !exists {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {col} {ty}"))?;
        }
    }
    Ok(())
}

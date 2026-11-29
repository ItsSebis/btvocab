//! SQLite storage: schema and connection setup.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::Connection;

pub const DB_FILE: &str = "btvocab.sqlite";

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS speech (
    id            TEXT PRIMARY KEY,      -- rede_id, e.g. ID2010010000 (same as official XML)
    source        TEXT NOT NULL,         -- e.g. 'zenodo-2026-01-17'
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
    text          TEXT NOT NULL,
    n_tokens_src  INTEGER
);
CREATE INDEX IF NOT EXISTS speech_wp ON speech(wahlperiode);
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
    wstf1            REAL
) WITHOUT ROWID;
"#;

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;",
    )?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

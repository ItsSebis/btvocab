//! btvocab — analyze German Bundestag plenary speech vocabulary by party.
//!
//! See PLAN.md for the research notes and roadmap, PROGRESS.md for status.

mod db;
mod metrics;
mod stats;
mod text;
mod zenodo;

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "btvocab", version, about, long_about = None)]
struct Cli {
    /// Working data directory (raw downloads, database, outputs).
    #[arg(long, global = true, default_value = "data")]
    data_dir: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Sync plenary protocols (DIP API discovery → XML files in <data-dir>/raw).
    Fetch {
        /// Only fetch this Wahlperiode (e.g. 20). Default: WP 19 onward.
        #[arg(long)]
        wahlperiode: Option<u16>,
        /// Only fetch protocols updated since this date (YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
    },
    /// Parse downloaded protocol XML into speeches + comments.
    Parse {
        /// Input directory with protocol XML files. Default: <data-dir>/raw.
        #[arg(long)]
        input: Option<PathBuf>,
    },
    /// Compute per-speech metrics (MTLD, readability, rarity, ...).
    Analyze {
        /// Restrict to these Wahlperioden (comma-separated, e.g. 20,21).
        #[arg(long, value_delimiter = ',')]
        wahlperiode: Vec<u16>,
        /// Output CSV path. Default: <data-dir>/metrics.csv.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate a static single-file HTML report.
    Report {
        /// Output HTML path. Default: <data-dir>/report.html.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Import the Zenodo CPP-BT `Reden_Gesamt` CSV/Parquet file (Phase 0).
    ImportZenodo {
        /// Path to the Reden_Gesamt CSV (optionally zipped) or Parquet file.
        file: PathBuf,
        /// Minimum Wahlperiode to import (speaker/party attribution exists from WP 18).
        #[arg(long, default_value_t = 18)]
        min_wahlperiode: u16,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Fetch { .. } => not_implemented("fetch"),
        Command::Parse { .. } => not_implemented("parse"),
        Command::Analyze { .. } => not_implemented("analyze"),
        Command::Report { .. } => not_implemented("report"),
        Command::ImportZenodo {
            file,
            min_wahlperiode,
        } => {
            if !file.exists() {
                bail!("input file not found: {}", file.display());
            }
            let db_path = db::db_path(&cli.data_dir);
            let mut conn = db::open(&db_path)?;
            eprintln!("importing {} → {}", file.display(), db_path.display());
            let stats = zenodo::import(
                &mut conn,
                &file,
                &zenodo::ImportOptions { min_wahlperiode },
            )?;
            eprintln!(
                "read {} rows, imported {} speeches ({} skipped: WP < {}), {} comments, {} quotes\n",
                stats.read,
                stats.imported,
                stats.skipped_wp,
                min_wahlperiode,
                stats.comments,
                stats.quotes
            );
            zenodo::print_summary(&conn)
        }
    }
}

fn not_implemented(cmd: &str) -> Result<()> {
    bail!("`{cmd}` is not implemented yet")
}

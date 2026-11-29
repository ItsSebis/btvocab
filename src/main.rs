//! btvocab — analyze German Bundestag plenary speech vocabulary by party.
//!
//! See PLAN.md for the research notes and roadmap, PROGRESS.md for status.

mod analyze;
mod comments;
mod db;
mod interactions;
mod metrics;
mod report;
mod stats;
mod text;
mod words;
mod xmlparse;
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
        /// Restrict the summary to these Wahlperioden (comma-separated). Empty = all.
        #[arg(long, value_delimiter = ',', default_value = "20,21")]
        wahlperiode: Vec<u16>,
        /// Summary CSV path. Default: <data-dir>/summary.csv.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Ignore speeches shorter than this many word tokens.
        #[arg(long, default_value_t = 50)]
        min_tokens: u32,
        /// Only MPs: exclude speeches given in a government role.
        #[arg(long)]
        exclude_government: bool,
        /// Hide groups with fewer speakers in the console table (still in CSV).
        #[arg(long, default_value_t = 5)]
        min_speakers: usize,
        /// Bootstrap resamples for confidence intervals.
        #[arg(long, default_value_t = 1000)]
        bootstrap: usize,
    },
    /// Distinctive vocabulary per party (weighted log-odds vs. other parties, per WP).
    Words {
        /// Wahlperioden (comma-separated). Empty = all.
        #[arg(long, value_delimiter = ',', default_value = "20,21")]
        wahlperiode: Vec<u16>,
        /// Output CSV path. Default: <data-dir>/distinctive_words.csv.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Words per party and direction in the CSV.
        #[arg(long, default_value_t = 100)]
        top: usize,
        /// Words per party shown in the console.
        #[arg(long, default_value_t = 20)]
        show: usize,
        /// Minimum combined count for a word to be listed.
        #[arg(long, default_value_t = 50)]
        min_count: u64,
        /// Prior strength (total pseudo-count alpha0).
        #[arg(long, default_value_t = 10_000.0)]
        prior_scale: f64,
        /// Only MPs: exclude speeches given in a government role.
        #[arg(long)]
        exclude_government: bool,
        /// Ignore speeches shorter than this many word tokens.
        #[arg(long, default_value_t = 50)]
        min_tokens: u32,
    },
    /// Applause / heckle / laughter matrix between parties from interjection comments.
    Interactions {
        /// Wahlperioden (comma-separated). Empty = all.
        #[arg(long, value_delimiter = ',', default_value = "20,21")]
        wahlperiode: Vec<u16>,
        /// Output CSV path. Default: <data-dir>/interactions.csv.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Kinds to print as matrices (applause, heckle, laughter, amusement, objection, agreement).
        #[arg(long, value_delimiter = ',', default_value = "applause,heckle")]
        show: Vec<String>,
        /// Hide parties with fewer speeches in the printed matrices.
        #[arg(long, default_value_t = 100)]
        min_speeches: u64,
    },
    /// Generate a static single-file HTML report (runs analyze, words, interactions).
    Report {
        /// Output HTML path. Default: <data-dir>/report.html.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Wahlperioden (comma-separated).
        #[arg(long, value_delimiter = ',', default_value = "20,21")]
        wahlperiode: Vec<u16>,
        /// Only MPs: exclude speeches given in a government role.
        #[arg(long)]
        exclude_government: bool,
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
        Command::Analyze {
            wahlperiode,
            out,
            min_tokens,
            exclude_government,
            min_speakers,
            bootstrap,
        } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let opts = analyze::SummaryOptions {
                wahlperioden: wahlperiode,
                min_tokens,
                exclude_government,
                min_speakers,
                bootstrap_iters: bootstrap,
            };
            let groups = analyze::summarize(&conn, &opts)?;
            let out = out.unwrap_or_else(|| cli.data_dir.join("summary.csv"));
            analyze::write_summary_csv(&out, &groups)?;
            analyze::print_summary(&groups, &opts);
            eprintln!("\nsummary written to {}", out.display());
            Ok(())
        }
        Command::Words {
            wahlperiode,
            out,
            top,
            show,
            min_count,
            prior_scale,
            exclude_government,
            min_tokens,
        } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let pop = analyze::SummaryOptions {
                wahlperioden: wahlperiode,
                min_tokens,
                exclude_government,
                min_speakers: 0,
                bootstrap_iters: 0,
            };
            let wo = words::WordsOptions {
                top_n: top,
                min_count,
                prior_scale,
            };
            let res = words::distinctive(&conn, &pop, &wo)?;
            let out = out.unwrap_or_else(|| cli.data_dir.join("distinctive_words.csv"));
            words::write_csv(&out, &res, &wo)?;
            words::print(&res, &wo, show, 20_000);
            eprintln!("\nwritten to {}", out.display());
            Ok(())
        }
        Command::Interactions {
            wahlperiode,
            out,
            show,
            min_speeches,
        } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let pop = analyze::SummaryOptions {
                wahlperioden: wahlperiode,
                min_tokens: 0,
                exclude_government: false,
                min_speakers: 0,
                bootstrap_iters: 0,
            };
            let it = interactions::compute(&conn, &pop)?;
            let out = out.unwrap_or_else(|| cli.data_dir.join("interactions.csv"));
            interactions::write_csv(&out, &it)?;
            for kind in &show {
                interactions::print_matrix(&it, kind, min_speeches);
            }
            eprintln!(
                "\n{} events parsed, {} unclassified ({:.1}%); written to {}",
                it.events_total,
                it.events_other,
                it.events_other as f64 * 100.0 / it.events_total.max(1) as f64,
                out.display()
            );
            Ok(())
        }
        Command::Report {
            out,
            wahlperiode,
            exclude_government,
        } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let opts = analyze::SummaryOptions {
                wahlperioden: wahlperiode,
                min_tokens: 50,
                exclude_government,
                min_speakers: 5,
                bootstrap_iters: 1000,
            };
            let groups = analyze::summarize(&conn, &opts)?;
            let wo = words::WordsOptions {
                top_n: 15,
                min_count: 50,
                prior_scale: 10_000.0,
            };
            let pw = words::distinctive(&conn, &opts, &wo)?;
            let it_opts = analyze::SummaryOptions {
                min_tokens: 0,
                ..opts.clone()
            };
            let it = interactions::compute(&conn, &it_opts)?;
            let source: String = conn.query_row(
                "SELECT group_concat(DISTINCT source) || ', sessions up to ' || MAX(date) FROM speech",
                [],
                |r| r.get(0),
            )?;
            let out = out.unwrap_or_else(|| cli.data_dir.join("report.html"));
            report::render(
                &out,
                &report::ReportInput {
                    groups: &groups,
                    opts: &opts,
                    words: &pw,
                    words_opts: &wo,
                    interactions: &it,
                    source_note: &source,
                },
            )?;
            eprintln!("report written to {}", out.display());
            Ok(())
        }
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

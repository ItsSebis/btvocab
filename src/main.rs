//! btvocab — analyze German Bundestag plenary speech vocabulary by party.
//!
//! See PLAN.md for the research notes and roadmap, PROGRESS.md for status.

mod admin;
mod adminauth;
mod adminlive;
mod analyze;
mod claimaudit;
mod claims;
mod claudecli;
mod comments;
mod db;
mod dip;
mod emotion;
mod export;
mod factpage;
mod fetch;
mod interactions;
mod llm;
mod llmjobs;
mod metrics;
mod nightly;
mod nightrun;
mod oldtext;
mod parse;
mod report;
mod reuse;
mod review;
mod stammdaten;
mod stats;
mod style;
mod text;
mod textarchive;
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
    /// Sync plenary protocols: DIP discovery → official XML in <data-dir>/raw/xml (incremental).
    Fetch {
        /// Wahlperioden: list and/or ranges, e.g. "19-21" or "1-18,20".
        #[arg(long, default_value = "19-21")]
        wahlperiode: String,
        /// Re-download files even if unchanged.
        #[arg(long)]
        force: bool,
        /// Parallel downloads.
        #[arg(long, default_value_t = 4)]
        jobs: usize,
        /// Download whole-WP archives (ppNN.zip) instead, for older WPs (e.g. --archive --wahlperiode 1-18).
        #[arg(long)]
        archive: bool,
        /// Download the MdB-Stammdaten (speaker ids for the text archives) into <data-dir>/stammdaten.
        #[arg(long)]
        stammdaten: bool,
    },
    /// Parse downloaded official XML (WP 18+) into speeches, comments and quotes (incremental).
    /// With --archive: parse the plain-text archives ppNN.zip (WP 1-17) instead (source 'bt-text').
    Parse {
        /// Re-parse all protocols even if unchanged.
        #[arg(long)]
        force: bool,
        /// Parse the text archives in <data-dir>/raw/archive (see `fetch --archive`).
        #[arg(long)]
        archive: bool,
        /// Wahlperioden for --archive, e.g. "14-17".
        #[arg(long, default_value = "14-17")]
        wahlperiode: String,
        /// With --archive: also store text speeches of WPs that have official XML (WP 18+).
        #[arg(long)]
        include_overlap: bool,
    },
    /// Validate the text segmenter against the official XML of the same sessions (WP 18).
    ValidateText {
        /// Wahlperiode with both a text archive and XML.
        #[arg(long, default_value_t = 18)]
        wahlperiode: u16,
        /// Only these session numbers, e.g. "50,51".
        #[arg(long, value_delimiter = ',')]
        sessions: Option<Vec<u32>>,
        /// Print unmatched speeches, party disagreements and word-ratio outliers.
        #[arg(long)]
        verbose: bool,
        /// Print the speeches of both sources side by side.
        #[arg(long)]
        dump: bool,
        /// Print the full text of these speech ids (XML "ID…" or text "T…").
        #[arg(long, value_delimiter = ',')]
        show: Vec<String>,
        /// Number of worst sessions to list.
        #[arg(long, default_value_t = 10)]
        worst: usize,
    },
    /// Compute per-speech metrics (MTLD, readability, rarity, ...).
    Analyze {
        /// Wahlperioden: list and/or ranges, e.g. "20-21" or "18-21".
        #[arg(long, default_value = "20-21")]
        wahlperiode: String,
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
        /// Wahlperioden: list and/or ranges, e.g. "20-21" or "18-21".
        #[arg(long, default_value = "20-21")]
        wahlperiode: String,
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
        /// Wahlperioden: list and/or ranges, e.g. "20-21" or "18-21".
        #[arg(long, default_value = "20-21")]
        wahlperiode: String,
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
    /// LLM labelling via OpenRouter (default: free NVIDIA Nemotron 3 Ultra). Slow but unattended:
    /// waits through rate limits and resumes where it stopped. Key: OPENROUTER_API_KEY or
    /// <data-dir>/openrouter_api_key.txt.
    Llm {
        #[command(subcommand)]
        cmd: LlmCmd,
        /// Model for labelling (OpenRouter id). Default: BTVOCAB_LLM_MODEL or the free Nemotron 3 Ultra.
        #[arg(long, global = true)]
        model: Option<String>,
        /// Minimum seconds between requests.
        #[arg(long, global = true, default_value_t = 4.0)]
        min_interval: f64,
        /// Reasoning effort for reasoning models ("none" to omit the parameter).
        #[arg(long, global = true, default_value = "low")]
        reasoning: String,
    },
    /// Local admin page for the nightly queue (progress, config, requeue). Binds to 127.0.0.1 only, no auth:
    /// from another machine use `ssh -L 8787:127.0.0.1:8787 host`.
    Admin {
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Bind address: 0.0.0.0 = local network (password protected), 127.0.0.1 = this machine only.
        #[arg(long, default_value = "0.0.0.0")]
        bind: String,
        /// Host name to accept besides IP addresses and localhost (e.g. the VM's name in the local
        /// network). Repeatable.
        #[arg(long = "allow-host")]
        allow_host: Vec<String>,
        /// Delete the admin password; the next access sets a new one (with a new setup code).
        #[arg(long)]
        reset_password: bool,
    },
    /// Nightly fact-check queue: status, configuration, requeue (docs/nightly-implementation-plan.md).
    Night {
        #[command(subcommand)]
        cmd: NightCmd,
    },
    /// Fact-check pilot: extract checkable factual claims from a small fixed sample of speeches
    /// with an LLM (OpenRouter), measure tokens/cost exactly and extrapolate to the corpus.
    /// Writes <data-dir>/claims_pilot.json (see docs/factcheck-plan.md).
    Claims {
        #[command(subcommand)]
        cmd: ClaimsCmd,
        /// OpenRouter model id. Default: the default LLM model.
        #[arg(long, global = true)]
        model: Option<String>,
        /// Reasoning effort ("none" to omit the parameter).
        #[arg(long, global = true, default_value = "low")]
        reasoning: String,
        /// Parallel requests assumed for the runtime estimate (paid models allow many).
        #[arg(long, global = true, default_value_t = 8.0)]
        concurrency: f64,
        /// Extraction prompt version (1 = pilot, 2 = atomic claims + period fields, 3 = numbered sentences, compact output).
        #[arg(long = "prompt-version", global = true, default_value_t = 1)]
        prompt_version: i64,
    },
    /// Emotion by topic: ed8 emotion rates per party relative to the average speech on the same
    /// agenda topic (needs `llm topics`). Writes <data-dir>/topic_emotion.csv.
    TopicEmotion {
        #[arg(long, default_value = "1-21")]
        wahlperiode: String,
        /// Topic labels of this model. Default: the default LLM model.
        #[arg(long)]
        model: Option<String>,
    },
    /// Export website data (JSON + CSV downloads) into <out>/data for the web frontend.
    Export {
        /// Output directory (the site root; data goes to <out>/data).
        #[arg(long, default_value = "build/site")]
        out: PathBuf,
        /// Wahlperioden: list and/or ranges.
        #[arg(long, default_value = "1-21")]
        wahlperiode: String,
        /// Bootstrap resamples for confidence intervals.
        #[arg(long, default_value_t = 1000)]
        bootstrap: usize,
    },
    /// Generate a static single-file HTML report (runs analyze, words, interactions).
    Report {
        /// Output HTML path. Default: <data-dir>/report.html.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Wahlperioden: list and/or ranges, e.g. "20-21" or "18-21".
        #[arg(long, default_value = "20-21")]
        wahlperiode: String,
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

#[derive(Debug, Subcommand)]
enum NightCmd {
    /// Work through the queue inside the window and budget (limits from `night config`; flags
    /// override them for this run only). Stops cleanly; rerun the next night.
    Run {
        /// Window end, HH:MM (local time of this machine).
        #[arg(long)]
        until: Option<String>,
        /// Night budget in $ list-price equivalent.
        #[arg(long)]
        budget: Option<f64>,
        #[arg(long)]
        weekly_cap: Option<f64>,
        /// Show what tonight would run, with estimated cost; changes nothing, no calls.
        #[arg(long)]
        dry_run: bool,
        /// Don't pause while Claude is in use on this machine (for manual daytime runs).
        #[arg(long)]
        no_pause: bool,
        /// Timer mode (every 5 min): start only inside the configured window (start–until), if no
        /// runner is active and this window had no scheduled run yet; otherwise exit quietly.
        #[arg(long)]
        scheduled: bool,
        /// Started by hand (admin page): does not count as this window's scheduled run.
        #[arg(long)]
        manual: bool,
    },
    /// What the admin page's live panel shows: active run, current jobs, live ETA per step (JSON).
    Live,
    /// Data of the public fact-check page from the pipeline tables → <data-dir>/factcheck.json
    /// (export copies it). Fetches cited sources of new checks (cached); no LLM calls.
    Page {
        /// Minimum audited confidence for a claim to be shown by default.
        #[arg(long, default_value_t = 60)]
        gate: i64,
    },
    /// Queue counts per stage / status / priority, last nights, failed jobs, sample progress, ETA.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Show or change the night configuration (every change is logged with reason 'manual').
    Config {
        #[arg(long)]
        budget: Option<f64>,
        #[arg(long)]
        weekly_cap: Option<f64>,
        #[arg(long)]
        weekly_ceiling: Option<f64>,
        /// Window end, HH:MM.
        #[arg(long)]
        until: Option<String>,
        /// Window start, HH:MM (the timer starts the runner within 5 min of it).
        #[arg(long)]
        start: Option<String>,
        /// Reuse checks of repeated claims (M9): on | off
        #[arg(long)]
        reuse_checks: Option<String>,
        /// Minimum audited confidence of a reused check.
        #[arg(long)]
        reuse_gate: Option<i64>,
        #[arg(long)]
        check_share: Option<f64>,
        /// on | off
        #[arg(long)]
        pause_when_active: Option<String>,
        /// 1 | 2 | auto
        #[arg(long)]
        jobs: Option<String>,
        #[arg(long)]
        freeze: bool,
        #[arg(long)]
        unfreeze: bool,
        #[arg(long)]
        extract_model: Option<String>,
        #[arg(long)]
        batch: Option<i64>,
        #[arg(long)]
        extract_prompt: Option<i64>,
        #[arg(long)]
        faith_model: Option<String>,
        #[arg(long)]
        check_model: Option<String>,
        #[arg(long)]
        check_version: Option<i64>,
        #[arg(long)]
        sample_seed: Option<i64>,
        #[arg(long)]
        sample_per_stratum: Option<i64>,
    },
    /// Put a job (id) or all failed jobs back to pending with 0 attempts.
    Requeue {
        /// A job id, or `failed`.
        target: String,
    },
}

#[derive(Debug, Subcommand)]
enum ClaimsCmd {
    /// Build the night queue (idempotent, no LLM calls): new speeches, manual requests, the
    /// sample walk, the extraction backlog. `--speech ID` first records a manual request (P2).
    Enqueue {
        #[arg(long = "speech")]
        speech: Vec<String>,
    },
    /// Run the extraction on the fixed pilot sample (~14 speeches; skips speeches already done),
    /// then print estimates and write claims_pilot.json.
    Pilot {
        /// Stop after this many new requests.
        #[arg(long)]
        limit: Option<usize>,
        /// Speech set: pilot | gold | latest:N.
        #[arg(long, default_value = "pilot")]
        set: String,
    },
    /// Write the 30-speech gold set for human labelling to <data-dir>/gold (CSV + offline page).
    GoldExport,
    /// Sentence-level precision / recall of every extraction run on the gold set against the
    /// human labels (<data-dir>/gold/gold_labels.csv, exported from the labelling page).
    GoldEval,
    /// M9: how often claims of the night pipeline's extraction run repeat a claim of an earlier
    /// speech (fingerprint: numbers + reference period + content words). No LLM calls.
    Dupes {
        /// Example pairs to print.
        #[arg(long, default_value_t = 15)]
        examples: usize,
    },
    /// Only recompute estimates and claims_pilot.json from stored pilot results (no API calls).
    Estimate,
    /// Run the pilot through the Claude Code CLI (`claude -p`, uses the Claude subscription):
    /// several speeches per call. Results are stored as model `claude-cli/<model>`, variant
    /// `batch<N>`; estimate them with `claims estimate --model claude-cli/<model> --reasoning batch<N>`.
    Cli {
        /// Claude model alias or id for `claude --model`.
        #[arg(long = "cli-model", default_value = "haiku")]
        cli_model: String,
        /// Speeches per call.
        #[arg(long, default_value_t = 5)]
        batch: usize,
        /// Speech set: pilot | latest:N (newest N debate speeches per party).
        #[arg(long, default_value = "pilot")]
        set: String,
    },
    /// Tier C: `claude -p` with web search drafts verdict suggestions (reputation-ranked sources,
    /// self-critical confidence) for the claims of the reference run (--model / --reasoning).
    /// Resumable; suggestions only (table claim_check).
    Check {
        #[arg(long = "cli-model", default_value = "haiku")]
        cli_model: String,
        /// Only numeric/statistical claims.
        #[arg(long)]
        numeric: bool,
        /// Stop after this many claims.
        #[arg(long)]
        limit: Option<usize>,
        /// Claims (of the same speech) per call. 1 = deepest research (measured: evidence 64 % → 79 %).
        #[arg(long, default_value_t = 1)]
        per_call: usize,
        /// Parallel claude processes.
        #[arg(long, default_value_t = 3)]
        jobs: usize,
        /// Speech set: pilot | latest:N.
        #[arg(long, default_value = "pilot")]
        set: String,
        /// Check prompt version.
        #[arg(long = "check-version", default_value_t = claims::CHECK_VERSION)]
        check_version: i64,
    },
    /// Alpha page data: checked claims of a speech set (default: newest 3 speeches per party) with
    /// AI verdicts and audited confidence → <data-dir>/factcheck_alpha.json (export copies it).
    /// Uses the extraction run --model/--reasoning (e.g. claude-cli/haiku, batch5).
    Alpha {
        #[arg(long = "cli-model", default_value = "haiku")]
        cli_model: String,
        #[arg(long, default_value = "latest:3")]
        set: String,
        #[arg(long = "check-version", default_value_t = claims::CHECK_VERSION)]
        check_version: i64,
        /// Minimum audited confidence shown by default.
        #[arg(long, default_value_t = 60)]
        gate: i64,
        /// Take extraction run, prompt version, check model and check version from
        /// `night config` (what the night runner produces) instead of the flags.
        #[arg(long)]
        night_config: bool,
    },
    /// Faithfulness check (claude -p, no tools, one call per speech): is each extracted claim
    /// asserted by the speaker and faithfully worded? Gate for the alpha page.
    Faithful {
        #[arg(long = "cli-model", default_value = "haiku")]
        cli_model: String,
        #[arg(long, default_value = "latest:3")]
        set: String,
        /// Also claims without a check result.
        #[arg(long)]
        all: bool,
    },
    /// Independent audit of the AI check suggestions: fetch every cited source, look for the
    /// value and the verbatim evidence quotes, compare model / rubric / audited confidence per
    /// prompt version (no LLM calls).
    Audit {
        #[arg(long = "cli-model", default_value = "haiku")]
        cli_model: String,
        /// Check prompt versions to compare.
        #[arg(long, value_delimiter = ',', default_value = "2,3")]
        versions: Vec<i64>,
        /// Speech set whose claims are compared.
        #[arg(long, default_value = "pilot")]
        set: String,
        /// Only numeric claims (the iteration dev set).
        #[arg(long)]
        numeric: bool,
    },
}

#[derive(Debug, Subcommand)]
enum LlmCmd {
    /// Classify agenda-item titles (WP 18+) into CAP policy topics.
    Topics {
        /// Stop after labelling this many titles in this run.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Label the emotion validation sample (built on first use).
    Emotions {
        #[arg(long)]
        limit: Option<usize>,
        /// Sample size when the sample is built (stratified by WP × party).
        #[arg(long, default_value_t = 2000)]
        sample_size: usize,
    },
    /// Topics, then emotions — the long unattended job.
    Run,
    /// Quality check: label the same items with another model and report agreement with the
    /// default model (and, for emotions, with the ed8 dictionary).
    Compare {
        /// topics | emotions
        #[arg(long)]
        task: String,
        /// Reference model (default: the default model).
        #[arg(long)]
        base: Option<String>,
        /// Number of items (taken from those the reference model has labelled).
        #[arg(long, default_value_t = 200)]
        n: usize,
        /// Only print the comparison from stored labels; no API calls.
        #[arg(long)]
        no_run: bool,
    },
    /// Progress per task and model.
    Status,
    /// Emotion validation: dictionary vs LLM labels on the sample, per party (no API calls).
    Validate,
    /// Cost and duration estimates for --model (full job and monthly updates), from measured usage.
    Cost {
        #[arg(long, default_value = "topics,emotions")]
        task: String,
    },
}

fn llm_client(data_dir: &std::path::Path, min_interval: f64, reasoning: &str) -> Result<llm::Client> {
    llm::Client::new(
        data_dir,
        llm::Config {
            min_interval: std::time::Duration::from_secs_f64(min_interval.max(0.0)),
            reasoning_effort: (reasoning != "none").then(|| reasoning.to_string()),
            ..Default::default()
        },
    )
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    llm::set_data_dir(&cli.data_dir);
    match cli.command {
        Command::Fetch {
            wahlperiode,
            force,
            jobs,
            archive,
            stammdaten,
        } => {
            if stammdaten {
                return stammdaten::fetch(&cli.data_dir, force);
            }
            let wps = parse_wp_list(&wahlperiode)?;

            if archive {
                return fetch::fetch_archives(&cli.data_dir, &wps, force);
            }
            let conn = db::open(&db::db_path(&cli.data_dir))?;
            let st = fetch::fetch(
                &conn,
                &cli.data_dir,
                &fetch::FetchOptions {
                    wahlperioden: wps,
                    force,
                    jobs,
                },
            )?;
            eprintln!(
                "listed {} protocols: {} downloaded, {} unchanged, {} XML not yet published, {} errors",
                st.listed, st.downloaded, st.unchanged, st.not_yet, st.errors
            );
            Ok(())
        }
        Command::Parse { force, archive: true, wahlperiode, include_overlap } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            let t = std::time::Instant::now();
            let st = textarchive::store_archives(
                &mut conn,
                &cli.data_dir,
                &parse_wp_list(&wahlperiode)?,
                force,
                include_overlap,
            )?;
            eprintln!(
                "{} archives: {} parsed into {} sessions / {} speeches, {} unchanged ({:.1}s)",
                st.archives,
                st.archives - st.skipped,
                st.sessions,
                st.speeches,
                st.skipped,
                t.elapsed().as_secs_f64()
            );
            Ok(())
        }
        Command::ValidateText { wahlperiode, sessions, verbose, dump, show, worst } => textarchive::validate(
            &cli.data_dir,
            wahlperiode,
            &textarchive::ValidateOptions { sessions, verbose, dump, show, worst },
        ),
        Command::Parse { force, .. } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            let st = parse::parse_all(&mut conn, &cli.data_dir, force)?;
            eprintln!(
                "{} protocols: {} parsed into {} speeches, {} unchanged, {} failed",
                st.protocols,
                st.protocols - st.skipped - st.failed,
                st.speeches,
                st.skipped,
                st.failed
            );
            Ok(())
        }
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
                wahlperioden: parse_wp_list(&wahlperiode)?,
                min_tokens,
                exclude_government,
                min_speakers,
                bootstrap_iters: bootstrap,
                by_bloc: false,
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
                wahlperioden: parse_wp_list(&wahlperiode)?,
                min_tokens,
                exclude_government,
                min_speakers: 0,
                bootstrap_iters: 0,
                by_bloc: false,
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
        Command::Llm { cmd, model, min_interval, reasoning } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            conn.execute_batch(llmjobs::SCHEMA)?;
            let model = model.unwrap_or_else(llm::default_model);
            use llmjobs::{RunOptions, Task};
            let run_task = |conn: &mut rusqlite::Connection, task: Task, limit: Option<usize>, sample: usize| -> Result<()> {
                if task == Task::Emotion {
                    analyze::compute(conn)?;
                    llmjobs::ensure_emotion_sample(conn, sample)?;
                }
                let items = match task {
                    Task::Topic => llmjobs::topic_items(conn)?,
                    Task::Emotion => llmjobs::emotion_items(conn)?,
                };
                let mut client = llm_client(&cli.data_dir, min_interval, &reasoning)?;
                let (n, left) = llmjobs::run(conn, &mut client, task, &items, &RunOptions { model: model.clone(), limit, only: None })?;
                eprintln!("{}: labelled {n} in this run, {left} not yet labelled", task.name());
                Ok(())
            };
            match cmd {
                LlmCmd::Topics { limit } => run_task(&mut conn, Task::Topic, limit, 0),
                LlmCmd::Emotions { limit, sample_size } => run_task(&mut conn, Task::Emotion, limit, sample_size),
                LlmCmd::Run => {
                    run_task(&mut conn, Task::Topic, None, 0)?;
                    run_task(&mut conn, Task::Emotion, None, 2000)
                }
                LlmCmd::Compare { task, base, n, no_run } => {
                    let task = Task::parse(&task)?;
                    let base = base.unwrap_or_else(llm::default_model);
                    if base == model {
                        anyhow::bail!("pass the model to compare with --model (reference: {base})");
                    }
                    let ids = llmjobs::compare_ids(&conn, task, &base, n)?;
                    if ids.is_empty() {
                        anyhow::bail!("the reference model {base} has no {} labels yet — run `btvocab llm {}` first", task.name(), task.name());
                    }
                    if !no_run {
                        let items = match task {
                            Task::Topic => llmjobs::topic_items(&conn)?,
                            Task::Emotion => llmjobs::emotion_items(&conn)?,
                        };
                        let mut client = llm_client(&cli.data_dir, min_interval, &reasoning)?;
                        llmjobs::run(&mut conn, &mut client, task, &items, &RunOptions { model: model.clone(), limit: None, only: Some(ids.clone()) })?;
                    }
                    llmjobs::report_compare(&conn, task, &base, &model, &ids)?;
                    llmjobs::print_costs(&conn, task, &[base.as_str(), model.as_str()])
                }
                LlmCmd::Cost { task } => {
                    for t in task.split(',') {
                        llmjobs::print_costs(&conn, Task::parse(t.trim())?, &[model.as_str()])?;
                    }
                    Ok(())
                }
                LlmCmd::Status => llmjobs::print_status(&conn),
                LlmCmd::Validate => {
                    llmjobs::print_validation(&llmjobs::emotion_validation(&conn, &model)?);
                    Ok(())
                }
            }
        }
        Command::Claims { cmd, model, reasoning, concurrency, prompt_version } => {
            claims::set_prompt_version(prompt_version)?;
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let model = model.unwrap_or_else(llm::default_model);
            // The cost estimate below is fitted on the fixed pilot sample only.
            let mut estimate_set = true;
            let (model, reasoning) = match cmd {
                ClaimsCmd::Enqueue { speech } => {
                    nightly::request_speeches(&conn, &speech)?;
                    let cfg = nightly::Config::load(&conn)?;
                    let t = std::time::Instant::now();
                    let st = nightly::enqueue(&conn, &cfg, &fetch::now_iso()[..10])?;
                    eprintln!("claims enqueue: {st} ({:.1} s)", t.elapsed().as_secs_f64());
                    return Ok(());
                }
                ClaimsCmd::Pilot { limit, set } => {
                    let (set_name, set) = (set.clone(), claims::speech_set(&conn, &set)?);
                    let mut client = llm_client(&cli.data_dir, 1.0, &reasoning)?;
                    let n = claims::run(&conn, &mut client, &model, &reasoning, limit, &set)?;
                    eprintln!("claims pilot: {n} new requests");
                    estimate_set = set_name == "pilot";
                    (model, reasoning)
                }
                ClaimsCmd::Cli { cli_model, batch, set } => {
                    let (set_name, set) = (set.clone(), claims::speech_set(&conn, &set)?);
                    let n = claims::run_cli(&conn, &cli.data_dir, &cli_model, batch, &set)?;
                    eprintln!("claims cli: {n} speeches labelled");
                    estimate_set = set_name == "pilot";
                    (format!("claude-cli/{cli_model}"), format!("batch{batch}"))
                }
                ClaimsCmd::Estimate => (model, reasoning),
                ClaimsCmd::GoldExport => {
                    claims::gold_export(&conn, &cli.data_dir.join("gold"))?;
                    return Ok(());
                }
                ClaimsCmd::GoldEval => {
                    claims::gold_eval(&conn, &cli.data_dir.join("gold").join("gold_labels.csv"))?;
                    return Ok(());
                }
                ClaimsCmd::Dupes { examples } => {
                    nightly::ensure_tables(&conn)?;
                    let p = nightly::Config::load(&conn)?.pipeline();
                    let v = reuse::measure(&conn, &p, examples)?;
                    println!(
                        "{} {} x{}: {} speeches, {} claims, {} repeat an earlier speech ({:.1} %); numeric {} of {} ({:.1} %)",
                        p.ref_model(), p.ref_variant(), p.prompt_version, v["speeches"], v["claims"], v["repeats"],
                        v["repeat_share"].as_f64().unwrap_or(0.0) * 100.0, v["numeric_repeats"], v["numeric_claims"],
                        v["numeric_repeat_share"].as_f64().unwrap_or(0.0) * 100.0
                    );
                    for e in v["examples"].as_array().into_iter().flatten() {
                        println!("  [{}]\n    {}\n    {}", e["bucket"].as_str().unwrap_or(""), e["earlier"].as_str().unwrap_or(""), e["later"].as_str().unwrap_or(""));
                    }
                    return Ok(());
                }
                ClaimsCmd::Check { cli_model, numeric, limit, per_call, jobs, set, check_version } => {
                    let set = claims::speech_set(&conn, &set)?;
                    claims::check_cli(&conn, &cli.data_dir, &cli_model, &model, &reasoning, &set, check_version, numeric, limit, per_call, jobs)?;
                    return Ok(());
                }
                ClaimsCmd::Faithful { cli_model, set, all } => {
                    let set = claims::speech_set(&conn, &set)?;
                    claims::faith_cli(&conn, &cli.data_dir, &cli_model, &model, &reasoning, &set, !all)?;
                    return Ok(());
                }
                ClaimsCmd::Alpha { mut cli_model, set, mut check_version, gate, night_config } => {
                    let (mut model, mut reasoning) = (model, reasoning);
                    if night_config {
                        nightly::ensure_tables(&conn)?;
                        let cfg = nightly::Config::load(&conn)?;
                        let p = cfg.pipeline();
                        claims::set_prompt_version(p.prompt_version)?;
                        (model, reasoning) = (p.ref_model(), p.ref_variant());
                        (cli_model, check_version) = (p.check_model.clone(), p.check_version);
                        eprintln!("claims alpha: night config → {model} {reasoning} x{}, check {cli_model} v{check_version}", p.prompt_version);
                    }
                    let set = claims::speech_set(&conn, &set)?;
                    let keys = claims::claim_keys(&conn, &model, &reasoning, &set, false)?;
                    claimaudit::print(&claimaudit::audit(&conn, &format!("claude-cli/{cli_model}"), &[check_version], Some(&keys))?);
                    let mut v = claims::alpha_json(&conn, &cli_model, &model, &reasoning, &set, check_version, gate)?;
                    // Iteration log: audit metrics per check prompt version on the pilot dev set
                    // (numeric claims of the Gemini extraction run).
                    let pilot = claims::sample(&conn)?;
                    let dev = claims::claim_keys(&conn, "google/gemini-2.5-flash", "none", &pilot, true)?;
                    let its = claimaudit::audit(&conn, &format!("claude-cli/{cli_model}"), &[2, 3, 4, 5, 6, 7, 8, 9], Some(&dev))?;
                    v["iterations"] = serde_json::Value::Array(its.iter().filter(|s| s.n > 0).map(claimaudit::to_json).collect());
                    for p in v["parties"].as_array().into_iter().flatten() {
                        eprintln!("  {:<24} {} checked, {} shown", p["party"].as_str().unwrap_or(""), p["checked"], p["shown"]);
                    }
                    let out = cli.data_dir.join("factcheck_alpha.json");
                    claims::write(&out, &v)?;
                    eprintln!("written to {}", out.display());
                    return Ok(());
                }
                ClaimsCmd::Audit { cli_model, versions, set, numeric } => {
                    let set = claims::speech_set(&conn, &set)?;
                    let keys = claims::claim_keys(&conn, &model, &reasoning, &set, numeric)?;
                    let sums = claimaudit::audit(&conn, &format!("claude-cli/{cli_model}"), &versions, Some(&keys))?;
                    claimaudit::print(&sums);
                    return Ok(());
                }
            };
            if !estimate_set {
                eprintln!("claims: cost estimate (claims_pilot.json) skipped — it is based on the pilot sample only");
                return Ok(());
            }
            let mut v = claims::estimate(&conn, &model, &reasoning, concurrency)?;
            // Other models / settings measured on the same speeches: estimates only (for comparison).
            let mut alt = Vec::new();
            for (m, r) in claims::runs(&conn)?.into_iter().filter(|(m, r)| !(*m == model && *r == reasoning)) {
                let mut a = claims::estimate(&conn, &m, &r, concurrency)?;
                if let Some(o) = a.as_object_mut() {
                    o.remove("speeches");
                    o.remove("system_prompt");
                }
                alt.push(a);
            }
            v["alternatives"] = serde_json::Value::Array(alt);
            let out = cli.data_dir.join("claims_pilot.json");
            claims::write(&out, &v)?;
            eprintln!("\nwritten to {}", out.display());
            Ok(())
        }
        Command::Admin { port, bind, allow_host, reset_password } => admin::serve(&cli.data_dir, &bind, port, allow_host, reset_password),
        Command::Night { cmd } => {
            let conn = db::open(&db::db_path(&cli.data_dir))?;
            nightly::ensure_tables(&conn)?;
            match cmd {
                NightCmd::Run { until, budget, weekly_cap, dry_run, no_pause, scheduled, manual } => {
                    if scheduled {
                        if let Some(why) = nightrun::scheduled_skip(&conn, &nightrun::Clock::now(&nightrun::SystemClock))? {
                            eprintln!("night: not starting ({why})");
                            return Ok(());
                        }
                    }
                    let o = nightrun::Overrides {
                        until, budget, weekly_cap, pause_when_active: no_pause.then_some(false), manual, check_active: true,
                    };
                    if dry_run {
                        nightrun::dry_run(&conn, &o)?;
                    } else {
                        let s = nightrun::run_night(&conn, cli.data_dir.clone(), o)?;
                        // Publish the fact-check page when this run finished anything (the publish
                        // service rebuilds the page data and site, and pushes only on change).
                        if s.done.iter().sum::<u32>() > 0 {
                            publish_after_run();
                        }
                        if s.stop_reason == "error" {
                            anyhow::bail!("night run stopped: failure rate above 20 %");
                        }
                    }
                }
                NightCmd::Page { gate } => {
                    let cfg = nightly::Config::load(&conn)?;
                    let v = factpage::build(&conn, &cfg, gate)?;
                    let p = &v["progress"];
                    eprintln!(
                        "fact-check page: {} of {} speeches extracted, {} claims; {} checked ({} in the sample), {} human-reviewed",
                        p["extracted"], p["eligible"], p["claims"], p["checked"], p["sample_checked"], p["human"]
                    );
                    let out = cli.data_dir.join("factcheck.json");
                    claims::write(&out, &v)?;
                    eprintln!("written to {}", out.display());
                }
                NightCmd::Live => {
                    println!("{}", serde_json::to_string_pretty(&adminlive::live(&conn, &adminlive::now())?)?);
                }
                NightCmd::Status { json } => {
                    let v = nightly::status(&conn)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&v)?);
                    } else {
                        nightly::print_status(&v);
                    }
                }
                NightCmd::Config {
                    budget, weekly_cap, weekly_ceiling, until, start, reuse_checks, reuse_gate, check_share, pause_when_active, jobs, freeze, unfreeze,
                    extract_model, batch, extract_prompt, faith_model, check_model, check_version, sample_seed, sample_per_stratum,
                } => {
                    let onoff = |v: &str| match v {
                        "on" => Ok("1"),
                        "off" => Ok("0"),
                        _ => Err(anyhow::anyhow!("--pause-when-active takes on or off")),
                    };
                    let mut changes: Vec<(&str, String)> = Vec::new();
                    let mut add = |f: &'static str, v: Option<String>| {
                        if let Some(v) = v {
                            changes.push((f, v));
                        }
                    };
                    add("budget", budget.map(|v| v.to_string()));
                    add("weekly_cap", weekly_cap.map(|v| v.to_string()));
                    add("weekly_ceiling", weekly_ceiling.map(|v| v.to_string()));
                    add("until_hhmm", until);
                    add("start_hhmm", start);
                    add("reuse_checks", reuse_checks.as_deref().map(onoff).transpose()?.map(str::to_string));
                    add("reuse_gate", reuse_gate.map(|v| v.to_string()));
                    add("check_share", check_share.map(|v| v.to_string()));
                    add("pause_when_active", pause_when_active.as_deref().map(onoff).transpose()?.map(str::to_string));
                    add("jobs", jobs);
                    add("frozen", if freeze { Some("1".into()) } else if unfreeze { Some("0".into()) } else { None });
                    add("extract_model", extract_model);
                    add("batch", batch.map(|v| v.to_string()));
                    add("prompt_version", extract_prompt.map(|v| v.to_string()));
                    add("faith_model", faith_model);
                    add("check_model", check_model);
                    add("check_version", check_version.map(|v| v.to_string()));
                    add("sample_seed", sample_seed.map(|v| v.to_string()));
                    add("sample_per_stratum", sample_per_stratum.map(|v| v.to_string()));
                    for (f, v) in changes {
                        if nightly::set(&conn, f, &v, "manual")? {
                            eprintln!("{f} = {v}");
                        }
                    }
                    nightly::print_config(&nightly::Config::load(&conn)?);
                }
                NightCmd::Requeue { target } => {
                    let n = nightly::requeue(&conn, &target)?;
                    eprintln!("requeued {n} job(s)");
                }
            }
            Ok(())
        }
        Command::TopicEmotion { wahlperiode, model } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            let model = model.unwrap_or_else(llm::default_model);
            let te = llmjobs::topic_emotion(&conn, &model, &parse_wp_list(&wahlperiode)?, 1000)?;
            let out = cli.data_dir.join("topic_emotion.csv");
            llmjobs::write_csv(&out, &te)?;
            llmjobs::print_summary(&te);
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
                wahlperioden: parse_wp_list(&wahlperiode)?,
                min_tokens: 0,
                exclude_government: false,
                min_speakers: 0,
                bootstrap_iters: 0,
                by_bloc: false,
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
        Command::Export {
            out,
            wahlperiode,
            bootstrap,
        } => {
            let mut conn = db::open(&db::db_path(&cli.data_dir))?;
            analyze::compute(&mut conn)?;
            export::export(
                &conn,
                &out,
                &export::ExportOptions {
                    wahlperioden: parse_wp_list(&wahlperiode)?,
                    bootstrap_iters: bootstrap,
                },
            )?;
            eprintln!("website data written to {}", out.join("data").display());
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
                wahlperioden: parse_wp_list(&wahlperiode)?,
                min_tokens: 50,
                exclude_government,
                min_speakers: 5,
                bootstrap_iters: 1000,
                by_bloc: false,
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

/// Parse "19-21", "1-18,20" into a sorted list of Wahlperioden.
fn parse_wp_list(s: &str) -> Result<Vec<u16>> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                let (a, b): (u16, u16) = (a.trim().parse()?, b.trim().parse()?);
                if a > b {
                    bail!("bad range {part}");
                }
                out.extend(a..=b);
            }
            None => out.push(part.parse()?),
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// Start `btvocab-publish.service` (deploy/publish.sh: page data → site → image push on change)
/// without waiting for it. BTVOCAB_NO_PUBLISH=1 turns it off; a missing unit is only logged.
fn publish_after_run() {
    if std::env::var_os("BTVOCAB_NO_PUBLISH").is_some_and(|v| v == "1") {
        eprintln!("night: publish skipped (BTVOCAB_NO_PUBLISH=1)");
        return;
    }
    match std::process::Command::new("systemctl").args(["--user", "start", "--no-block", "btvocab-publish.service"]).status() {
        Ok(s) if s.success() => eprintln!("night: publish started (btvocab-publish.service)"),
        Ok(s) => eprintln!("night: could not start btvocab-publish.service ({s}) — the page updates with the daily update"),
        Err(e) => eprintln!("night: could not run systemctl ({e}) — the page updates with the daily update"),
    }
}

use anyhow::{Context, Result};
use clap::Parser;
use std::fs;
use std::path::PathBuf;

#[path = "../research/predictive_advisory.rs"]
mod predictive_advisory;
#[allow(dead_code)]
#[path = "../research/predictive_baseline.rs"]
mod predictive_baseline;

use predictive_advisory::{Config, evaluate};
use predictive_baseline::parse_jsonl;

#[derive(Debug, Parser)]
#[command(
    name = "predictive-advisory",
    about = "Evaluate local-model commit grouping over sanitized structural records"
)]
struct Cli {
    /// Held-out JSONL records produced by the predictive dataset extractor.
    #[arg(long)]
    input: PathBuf,

    /// Loopback OpenAI-compatible API root, for example http://127.0.0.1:8121/v1.
    #[arg(long)]
    prediction_url: Option<String>,

    /// Local model identifier.
    #[arg(long, default_value = "jevk5-4b")]
    model: String,

    /// Per-request timeout in seconds.
    #[arg(long, default_value_t = 120.0)]
    timeout_seconds: f64,

    /// Pretty-print the machine-readable report.
    #[arg(long)]
    pretty: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let input = fs::read_to_string(&cli.input)
        .with_context(|| format!("unable to read {}", cli.input.display()))?;
    let records = parse_jsonl(&input)?;
    let prediction_url = cli
        .prediction_url
        .or_else(|| std::env::var("GIT_AUTOCOMMIT_PREDICTION_URL").ok())
        .context("provide --prediction-url or set GIT_AUTOCOMMIT_PREDICTION_URL")?;
    let report = evaluate(
        &records,
        &Config {
            prediction_url,
            model: cli.model,
            timeout_seconds: cli.timeout_seconds,
        },
    )?;

    let rendered = if cli.pretty {
        serde_json::to_string_pretty(&report)?
    } else {
        serde_json::to_string(&report)?
    };
    println!("{rendered}");
    Ok(())
}

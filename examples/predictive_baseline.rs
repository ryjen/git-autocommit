use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use std::fs;
use std::path::{Path, PathBuf};

#[path = "../research/predictive_baseline.rs"]
#[allow(dead_code)]
mod predictive_baseline;

use predictive_baseline::{
    BaselineKind, CORPUS_EXPERIMENT_SCHEMA, CorpusExperimentReport, evaluate,
    evaluate_all_baselines, evaluate_nearest_neighbor, evaluate_nearest_neighbor_timed,
    evaluate_timed, load_corpus, parse_jsonl,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Baseline {
    SingleGroup,
    Singleton,
    ParentDirectory,
    NearestNeighbor,
    All,
}

impl Baseline {
    fn direct(self) -> Option<BaselineKind> {
        match self {
            Self::SingleGroup => Some(BaselineKind::SingleGroup),
            Self::Singleton => Some(BaselineKind::Singleton),
            Self::ParentDirectory => Some(BaselineKind::ParentDirectory),
            Self::NearestNeighbor | Self::All => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Split {
    Train,
    Validation,
    Test,
}

impl Split {
    fn name(self) -> &'static str {
        match self {
            Self::Train => "train",
            Self::Validation => "validation",
            Self::Test => "test",
        }
    }

    fn order(self) -> usize {
        match self {
            Self::Train => 0,
            Self::Validation => 1,
            Self::Test => 2,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "predictive-baseline",
    about = "Evaluate commit-structure baselines over local JSONL records or a manifested corpus"
)]
struct Cli {
    /// Evaluation JSONL dataset records.
    #[arg(long, conflicts_with = "manifest")]
    input: Option<PathBuf>,

    /// Separate training JSONL records, required only for nearest-neighbor.
    #[arg(long)]
    train: Option<PathBuf>,

    /// predictive.corpus-manifest/v1 file; enables split-bound evaluation.
    #[arg(long, conflicts_with = "input")]
    manifest: Option<PathBuf>,

    /// Git repository used to verify manifest and split blob IDs.
    #[arg(long)]
    repo: Option<PathBuf>,

    /// Held-out split to score when using --manifest.
    #[arg(long, value_enum)]
    split: Option<Split>,

    /// Earlier split used to train nearest-neighbor when using --manifest.
    #[arg(long, value_enum)]
    train_split: Option<Split>,

    /// Baseline to score.
    #[arg(long, value_enum)]
    baseline: Baseline,

    /// Pretty-print the machine-readable report.
    #[arg(long)]
    pretty: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let rendered = match (&cli.input, &cli.manifest) {
        (Some(input_path), None) => evaluate_jsonl(&cli, input_path)?,
        (None, Some(manifest_path)) => evaluate_corpus(&cli, manifest_path)?,
        _ => bail!("provide exactly one of --input or --manifest"),
    };
    println!("{rendered}");
    Ok(())
}

fn evaluate_jsonl(cli: &Cli, input_path: &Path) -> Result<String> {
    if cli.repo.is_some() || cli.split.is_some() || cli.train_split.is_some() {
        bail!("--repo, --split, and --train-split require --manifest");
    }
    if cli.baseline == Baseline::All {
        bail!("--baseline all requires --manifest to bind the comparison to a corpus split");
    }

    let input = fs::read_to_string(input_path)
        .with_context(|| format!("unable to read {}", input_path.display()))?;
    let evaluation = parse_jsonl(&input)?;
    let report = match cli.baseline {
        Baseline::NearestNeighbor => {
            let train_path = cli
                .train
                .as_ref()
                .context("--train is required for --baseline nearest-neighbor")?;
            let train_input = fs::read_to_string(train_path)
                .with_context(|| format!("unable to read {}", train_path.display()))?;
            let training = parse_jsonl(&train_input)?;
            evaluate_nearest_neighbor(&training, &evaluation)?
        }
        baseline => {
            if cli.train.is_some() {
                bail!("--train is accepted only for --baseline nearest-neighbor");
            }
            evaluate(
                &evaluation,
                baseline.direct().context("expected a single baseline")?,
            )?
        }
    };
    render(&report, cli.pretty)
}

fn evaluate_corpus(cli: &Cli, manifest_path: &Path) -> Result<String> {
    if cli.train.is_some() {
        bail!("--train is accepted only with --input; use --train-split with --manifest");
    }
    let repo = cli
        .repo
        .as_ref()
        .context("--repo is required when using --manifest")?;
    let evaluation_split = cli
        .split
        .context("--split is required when using --manifest")?;
    if evaluation_split == Split::Train {
        bail!("--split must select validation or test, not the training split");
    }

    let needs_training = matches!(cli.baseline, Baseline::NearestNeighbor | Baseline::All);
    let training_split = if needs_training {
        let training_split = cli
            .train_split
            .context("--train-split is required for nearest-neighbor comparisons")?;
        if training_split.order() >= evaluation_split.order() {
            bail!("--train-split must precede the held-out --split");
        }
        Some(training_split)
    } else {
        if cli.train_split.is_some() {
            bail!("--train-split is accepted only for nearest-neighbor comparisons");
        }
        None
    };

    let mut selected_splits = vec![evaluation_split.name()];
    if let Some(training_split) = training_split {
        selected_splits.push(training_split.name());
    }
    let corpus = load_corpus(manifest_path, repo, &selected_splits)?;
    let evaluation = &corpus
        .splits
        .get(evaluation_split.name())
        .context("loaded corpus is missing the selected evaluation split")?
        .records;
    let training = training_split
        .map(|split| {
            corpus
                .splits
                .get(split.name())
                .map(|loaded| loaded.records.as_slice())
                .context("loaded corpus is missing the selected training split")
        })
        .transpose()?;

    let baselines = match cli.baseline {
        Baseline::All => evaluate_all_baselines(
            training.context("all-baseline comparison requires a training split")?,
            evaluation,
        )?,
        Baseline::NearestNeighbor => vec![evaluate_nearest_neighbor_timed(
            training.context("nearest-neighbor evaluation requires a training split")?,
            evaluation,
        )?],
        baseline => vec![evaluate_timed(
            evaluation,
            baseline.direct().context("expected a single baseline")?,
        )?],
    };
    let training_provenance = training_split
        .map(|split| {
            corpus
                .splits
                .get(split.name())
                .map(|loaded| loaded.provenance.clone())
                .context("loaded corpus is missing the selected training split")
        })
        .transpose()?;
    let evaluation_provenance = corpus
        .splits
        .get(evaluation_split.name())
        .context("loaded corpus is missing the selected evaluation split")?
        .provenance
        .clone();
    let report = CorpusExperimentReport {
        schema: CORPUS_EXPERIMENT_SCHEMA,
        corpus: corpus.provenance,
        training: training_provenance,
        evaluation: evaluation_provenance,
        baselines,
    };
    render(&report, cli.pretty)
}

fn render(value: &impl serde::Serialize, pretty: bool) -> Result<String> {
    if pretty {
        Ok(serde_json::to_string_pretty(value)?)
    } else {
        Ok(serde_json::to_string(value)?)
    }
}

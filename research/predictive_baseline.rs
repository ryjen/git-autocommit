use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

#[path = "corpus_history.rs"]
pub(crate) mod corpus_history;
#[path = "git_object.rs"]
mod git_object;

pub const SINGLE_GROUP_BASELINE: &str = "sanity-single-group/v1";
pub const SINGLETON_BASELINE: &str = "sanity-singleton/v1";
pub const PARENT_DIRECTORY_BASELINE: &str = "parent-directory/v1";
pub const NEAREST_NEIGHBOR_BASELINE: &str = "nearest-neighbor-transfer/v1";
const CORPUS_MANIFEST_SCHEMA: &str = "predictive.corpus-manifest/v1";
pub const CORPUS_EXPERIMENT_SCHEMA: &str = "predictive.baseline-experiment/v1";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_BASELINE_SPLIT_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaselineKind {
    SingleGroup,
    Singleton,
    ParentDirectory,
}

impl BaselineKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::SingleGroup => SINGLE_GROUP_BASELINE,
            Self::Singleton => SINGLETON_BASELINE,
            Self::ParentDirectory => PARENT_DIRECTORY_BASELINE,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatasetRecord {
    pub schema: String,
    pub sample_id: String,
    pub observation: Observation,
    pub target: Target,
    pub provenance: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub schema: String,
    pub feature_profile: String,
    pub paths: Vec<PathObservation>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PathObservation {
    pub id: String,
    pub path: EncodedPath,
    pub status: String,
    pub binary: bool,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
    pub path_depth: usize,
    pub suffix: Option<String>,
    pub low_value: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodedPath {
    pub encoding: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub schema: String,
    pub groups: Vec<TargetGroup>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetGroup {
    pub id: String,
    pub paths: Vec<String>,
    pub source_commit_oids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    labels: Vec<usize>,
}

impl Partition {
    pub fn group_count(&self) -> usize {
        self.labels
            .iter()
            .copied()
            .max()
            .map_or(0, |value| value + 1)
    }
}

#[derive(Debug)]
struct PartitionCounts {
    contingency: BTreeMap<(usize, usize), u64>,
    target_sizes: BTreeMap<usize, u64>,
    predicted_sizes: BTreeMap<usize, u64>,
    total: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct PairCounts {
    pub true_positive: u64,
    pub false_positive: u64,
    pub false_negative: u64,
    pub true_negative: u64,
}

impl PairCounts {
    fn add(&mut self, other: Self) {
        self.true_positive += other.true_positive;
        self.false_positive += other.false_positive;
        self.false_negative += other.false_negative;
        self.true_negative += other.true_negative;
    }

    fn precision(self) -> Option<f64> {
        ratio(self.true_positive, self.true_positive + self.false_positive)
    }

    fn recall(self) -> Option<f64> {
        ratio(self.true_positive, self.true_positive + self.false_negative)
    }

    fn f1(self) -> Option<f64> {
        match (self.precision(), self.recall()) {
            (Some(precision), Some(recall)) if precision + recall > 0.0 => {
                Some(2.0 * precision * recall / (precision + recall))
            }
            (Some(0.0), Some(0.0)) => Some(0.0),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SampleMetrics {
    pub sample_id: String,
    pub path_count: usize,
    pub target_group_count: usize,
    pub predicted_group_count: usize,
    pub group_count_abs_error: usize,
    pub pair_counts: PairCounts,
    pub pairwise_precision: Option<f64>,
    pub pairwise_recall: Option<f64>,
    pub pairwise_f1: Option<f64>,
    pub adjusted_rand_index: f64,
    pub exact_partition_match: bool,
    pub has_binary: bool,
    pub has_low_value: bool,
    pub textual_change_lines: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AggregateMetrics {
    pub samples: usize,
    pub pair_counts: PairCounts,
    pub pairwise_precision: Option<f64>,
    pub pairwise_recall: Option<f64>,
    pub pairwise_f1: Option<f64>,
    pub mean_adjusted_rand_index: f64,
    pub exact_partition_match_rate: f64,
    pub mean_group_count_abs_error: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SegmentMetrics {
    pub segment: String,
    #[serde(flatten)]
    pub metrics: AggregateMetrics,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvaluationReport {
    pub schema: &'static str,
    pub baseline: String,
    pub observation_schema: &'static str,
    pub feature_profile: &'static str,
    pub low_value_profile: String,
    pub sample_count: usize,
    pub aggregate: AggregateMetrics,
    pub by_path_count: Vec<SegmentMetrics>,
    pub by_target_group_count: Vec<SegmentMetrics>,
    pub by_binary_presence: Vec<SegmentMetrics>,
    pub by_low_value_presence: Vec<SegmentMetrics>,
    pub by_change_size: Vec<SegmentMetrics>,
    pub samples: Vec<SampleMetrics>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusManifestFile {
    schema: String,
    split_policy: String,
    history_fingerprint: String,
    limits: CorpusLimits,
    oid_algorithm: String,
    git_version: String,
    history: CorpusHistory,
    extraction: CorpusExtraction,
    splits: Vec<CorpusSplit>,
    total_samples: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusLimits {
    max_history_commits: usize,
    max_split_bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusHistory {
    start_oid: String,
    end_oid: String,
    train_end_oid: String,
    validation_end_oid: String,
    commit_count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusExtraction {
    observation_schema: String,
    target_schema: String,
    feature_profile: String,
    low_value_profile: String,
    extractor_version: String,
    rename_detection: bool,
    content_bearing_features: bool,
    min_commits: usize,
    max_commits: usize,
    max_paths: usize,
    max_record_bytes: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorpusSplit {
    name: String,
    file: String,
    blob_id: String,
    first_commit_oid: String,
    last_commit_oid: String,
    commit_count: usize,
    candidate_windows: usize,
    sample_count: usize,
    exclusions: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CorpusProvenance {
    pub schema: String,
    pub manifest_digest: String,
    pub split_policy: String,
    pub history_fingerprint: String,
    pub oid_algorithm: String,
    pub git_version: String,
    pub observation_schema: String,
    pub target_schema: String,
    pub feature_profile: String,
    pub low_value_profile: String,
    pub total_samples: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CorpusSplitProvenance {
    pub name: String,
    pub blob_id: String,
    pub sample_count: usize,
    pub exclusions: BTreeMap<String, usize>,
}

#[derive(Debug)]
pub struct LoadedCorpusSplit {
    pub provenance: CorpusSplitProvenance,
    pub records: Vec<DatasetRecord>,
}

#[derive(Debug)]
pub struct LoadedCorpus {
    pub provenance: CorpusProvenance,
    pub splits: BTreeMap<String, LoadedCorpusSplit>,
}

#[derive(Debug, Serialize)]
pub struct TimedBaselineReport {
    pub baseline: String,
    pub elapsed_milliseconds: f64,
    pub report: EvaluationReport,
}

#[derive(Debug, Serialize)]
pub struct CorpusExperimentReport {
    pub schema: &'static str,
    pub corpus: CorpusProvenance,
    pub training: Option<CorpusSplitProvenance>,
    pub evaluation: CorpusSplitProvenance,
    pub baselines: Vec<TimedBaselineReport>,
}

pub fn parse_jsonl(input: &str) -> Result<Vec<DatasetRecord>> {
    let mut records = Vec::new();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record = serde_json::from_str::<DatasetRecord>(line)
            .with_context(|| format!("invalid dataset JSON on line {}", index + 1))?;
        records.push(record);
    }
    if records.is_empty() {
        bail!("dataset input contains no records");
    }
    Ok(records)
}

pub fn load_corpus(
    manifest_path: &Path,
    repo: &Path,
    requested_splits: &[&str],
) -> Result<LoadedCorpus> {
    if requested_splits.is_empty() {
        bail!("at least one corpus split must be selected");
    }

    let manifest_size = fs::metadata(manifest_path)
        .with_context(|| format!("unable to inspect {}", manifest_path.display()))?
        .len();
    if manifest_size > MAX_MANIFEST_BYTES {
        bail!(
            "corpus manifest is {manifest_size} bytes, exceeding the {MAX_MANIFEST_BYTES}-byte limit"
        );
    }
    let manifest_bytes = fs::read(manifest_path)
        .with_context(|| format!("unable to read {}", manifest_path.display()))?;
    let manifest: CorpusManifestFile = serde_json::from_slice(&manifest_bytes)
        .context("invalid predictive corpus manifest JSON")?;
    validate_corpus_manifest(&manifest)?;
    let history = verified_history(repo, &manifest)?;

    let manifest_object_id = git_object::hash_object(repo, &manifest_bytes)
        .context("unable to hash predictive corpus manifest")?;
    let manifest_digest = format!("git-blob-{}:{manifest_object_id}", manifest.oid_algorithm);
    let manifest_dir = manifest_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut splits = BTreeMap::new();
    let mut selected_sample_ids = BTreeSet::new();

    for requested in requested_splits {
        if splits.contains_key(*requested) {
            bail!("corpus split {requested:?} was selected more than once");
        }
        let split = manifest
            .splits
            .iter()
            .find(|split| split.name == *requested)
            .with_context(|| format!("corpus manifest has no {requested:?} split"))?;
        let path = manifest_dir.join(&split.file);
        let split_size = fs::metadata(&path)
            .with_context(|| format!("unable to inspect corpus split {}", path.display()))?
            .len();
        if split_size > manifest.limits.max_split_bytes as u64
            || split_size > MAX_BASELINE_SPLIT_BYTES
        {
            bail!(
                "corpus split {} is {split_size} bytes, exceeding the declared or evaluator limit",
                split.name
            );
        }
        let bytes = fs::read(&path)
            .with_context(|| format!("unable to read corpus split {}", path.display()))?;
        let actual_blob_id = git_object::hash_object(repo, &bytes)
            .with_context(|| format!("unable to hash corpus split {}", path.display()))?;
        let actual_blob_id = format!("git-blob-{}:{actual_blob_id}", manifest.oid_algorithm);
        if actual_blob_id != split.blob_id {
            bail!(
                "corpus split {} blob ID does not match the manifest",
                split.name
            );
        }
        let input = std::str::from_utf8(&bytes)
            .with_context(|| format!("corpus split {} is not valid UTF-8", split.name))?;
        if input
            .lines()
            .any(|line| line.len() > manifest.extraction.max_record_bytes)
        {
            bail!(
                "corpus split {} contains a record exceeding the manifest record-size limit",
                split.name
            );
        }
        let records = parse_jsonl(input)
            .with_context(|| format!("unable to parse corpus split {}", split.name))?;
        let low_value_profile = validate_record_set(&records, &split.name)?;
        if low_value_profile != manifest.extraction.low_value_profile {
            bail!(
                "corpus split {} low_value_profile does not match the manifest",
                split.name
            );
        }
        if records.len() != split.sample_count {
            bail!(
                "corpus split {} has {} records but the manifest declares {}",
                split.name,
                records.len(),
                split.sample_count
            );
        }
        for record in &records {
            verify_membership(record, &manifest, split, &history)?;
            if !selected_sample_ids.insert(record.sample_id.clone()) {
                bail!(
                    "sample_id {:?} appears in more than one selected corpus split",
                    record.sample_id
                );
            }
        }

        splits.insert(
            split.name.clone(),
            LoadedCorpusSplit {
                provenance: CorpusSplitProvenance {
                    name: split.name.clone(),
                    blob_id: split.blob_id.clone(),
                    sample_count: split.sample_count,
                    exclusions: split.exclusions.clone(),
                },
                records,
            },
        );
    }

    Ok(LoadedCorpus {
        provenance: CorpusProvenance {
            schema: manifest.schema,
            manifest_digest,
            split_policy: manifest.split_policy,
            history_fingerprint: manifest.history_fingerprint,
            oid_algorithm: manifest.oid_algorithm,
            git_version: manifest.git_version,
            observation_schema: manifest.extraction.observation_schema,
            target_schema: manifest.extraction.target_schema,
            feature_profile: manifest.extraction.feature_profile,
            low_value_profile: manifest.extraction.low_value_profile,
            total_samples: manifest.total_samples,
        },
        splits,
    })
}

fn verified_history(repo: &Path, manifest: &CorpusManifestFile) -> Result<Vec<String>> {
    use corpus_history::{direct_parent, first_parent_range, git_text, history_fingerprint};

    let h = &manifest.history;
    if h.commit_count > 10_000 {
        bail!("corpus exceeds evaluator history limit of 10000 commits");
    }
    let format = git_text(repo, &["rev-parse", "--show-object-format"], None)?;
    if format != manifest.oid_algorithm
        || history_fingerprint(repo, &format, &h.start_oid, &h.end_oid)?
            != manifest.history_fingerprint
    {
        bail!("repository format or history fingerprint mismatch");
    }
    let base = direct_parent(repo, &h.start_oid)?;
    let commits = first_parent_range(repo, &base, &h.end_oid, h.commit_count)?;
    if commits.len() != h.commit_count {
        bail!("corpus history length mismatch");
    }
    let mut offset = 0;
    for split in &manifest.splits {
        let end = offset + split.commit_count;
        if commits[offset] != split.first_commit_oid || commits[end - 1] != split.last_commit_oid {
            bail!("corpus split boundaries disagree with repository history");
        }
        offset = end;
    }
    let mut history = vec![base];
    history.extend(commits);
    Ok(history)
}

fn verify_membership(
    record: &DatasetRecord,
    manifest: &CorpusManifestFile,
    split: &CorpusSplit,
    history: &[String],
) -> Result<()> {
    let window = window_commit_oids(record, &split.name)?;
    let size = window.len();
    let policy = &manifest.extraction;
    let provenance = &record.provenance;
    let expected = serde_json::json!({
        "min_commits": size,
        "max_commits": size,
        "max_paths": policy.max_paths,
        "max_record_bytes": policy.max_record_bytes,
        "feature_profile": policy.feature_profile,
        "low_value_profile": policy.low_value_profile,
        "rename_detection": policy.rename_detection,
    });
    if provenance["oid_algorithm"] != manifest.oid_algorithm
        || provenance["extractor_version"] != policy.extractor_version
        || provenance["extraction"] != expected
        || !(policy.min_commits..=policy.max_commits).contains(&size)
        || record.observation.paths.len() > policy.max_paths
    {
        bail!("record extraction policy or bounds disagree with manifest");
    }
    let offset = manifest
        .splits
        .iter()
        .take_while(|entry| entry.name != split.name)
        .map(|entry| entry.commit_count)
        .sum::<usize>();
    let commits = &history[offset + 1..=offset + split.commit_count];
    let start = commits
        .iter()
        .position(|oid| oid == window[0])
        .context("record window starts outside declared split")?;
    let actual = commits[start..].iter().take(size).map(String::as_str);
    if !actual.eq(window.iter().copied())
        || provenance["base_oid"] != history[offset + start]
        || provenance["tip_oid"] != window[size - 1]
        || record
            .target
            .groups
            .iter()
            .flat_map(|group| &group.source_commit_oids)
            .any(|oid| !window.contains(&oid.as_str()))
    {
        bail!("record history does not match declared split window");
    }
    Ok(())
}

fn validate_corpus_manifest(manifest: &CorpusManifestFile) -> Result<()> {
    if manifest.schema != CORPUS_MANIFEST_SCHEMA {
        bail!("unsupported corpus manifest schema {:?}", manifest.schema);
    }
    if manifest.split_policy != "explicit-temporal-boundaries/v1" {
        bail!(
            "unsupported corpus split policy {:?}",
            manifest.split_policy
        );
    }
    if !matches!(manifest.oid_algorithm.as_str(), "sha1" | "sha256") {
        bail!(
            "unsupported corpus Git object format {:?}",
            manifest.oid_algorithm
        );
    }
    validate_git_blob_id(&manifest.history_fingerprint, &manifest.oid_algorithm)
        .context("invalid corpus history fingerprint")?;
    if manifest.git_version.is_empty() {
        bail!("corpus manifest has an empty Git version");
    }
    if manifest.limits.max_history_commits == 0
        || manifest.limits.max_split_bytes == 0
        || manifest.history.commit_count == 0
        || manifest.history.commit_count > manifest.limits.max_history_commits
    {
        bail!("corpus history or resource limits are invalid");
    }
    for oid in [
        &manifest.history.start_oid,
        &manifest.history.end_oid,
        &manifest.history.train_end_oid,
        &manifest.history.validation_end_oid,
    ] {
        validate_git_oid(oid, &manifest.oid_algorithm)
            .context("corpus history contains an invalid commit OID")?;
    }

    let extraction = &manifest.extraction;
    if extraction.observation_schema != "change.observation/v1"
        || extraction.target_schema != "commit.structure/v1"
        || extraction.feature_profile != "structural-v1"
        || extraction.low_value_profile.is_empty()
        || extraction.extractor_version.is_empty()
        || extraction.rename_detection
        || extraction.content_bearing_features
        || extraction.min_commits < 2
        || extraction.max_commits < extraction.min_commits
        || extraction.max_paths == 0
        || extraction.max_record_bytes == 0
    {
        bail!("corpus extraction metadata is unsupported or invalid");
    }

    let expected_names = ["train", "validation", "test"];
    if manifest.splits.len() != expected_names.len() {
        bail!("corpus manifest must declare train, validation, and test splits");
    }
    let mut total_samples = 0usize;
    let mut total_commits = 0usize;
    for (split, expected_name) in manifest.splits.iter().zip(expected_names) {
        if split.name != expected_name || split.file != format!("{expected_name}.jsonl") {
            bail!("corpus splits must be ordered and named train, validation, test");
        }
        validate_git_blob_id(&split.blob_id, &manifest.oid_algorithm)
            .with_context(|| format!("invalid {} split blob ID", split.name))?;
        for oid in [&split.first_commit_oid, &split.last_commit_oid] {
            validate_git_oid(oid, &manifest.oid_algorithm)
                .with_context(|| format!("{} split has an invalid commit OID", split.name))?;
        }
        if split.sample_count == 0
            || split.commit_count == 0
            || split.candidate_windows < split.sample_count
        {
            bail!("{} split counts are invalid", split.name);
        }
        let excluded_count = split
            .exclusions
            .values()
            .try_fold(0usize, |total, count| total.checked_add(*count))
            .context("corpus exclusion count overflow")?;
        if split.sample_count.checked_add(excluded_count) != Some(split.candidate_windows) {
            bail!(
                "{} split candidate count does not equal samples plus exclusions",
                split.name
            );
        }
        total_samples = total_samples
            .checked_add(split.sample_count)
            .context("corpus sample count overflow")?;
        total_commits = total_commits
            .checked_add(split.commit_count)
            .context("corpus commit count overflow")?;
    }
    if manifest.splits[0].first_commit_oid != manifest.history.start_oid
        || manifest.splits[0].last_commit_oid != manifest.history.train_end_oid
        || manifest.splits[1].last_commit_oid != manifest.history.validation_end_oid
        || manifest.splits[2].last_commit_oid != manifest.history.end_oid
    {
        bail!("corpus split boundaries do not match the history manifest");
    }
    if total_samples != manifest.total_samples || total_commits != manifest.history.commit_count {
        bail!("corpus totals do not match the split manifest");
    }
    Ok(())
}

fn validate_git_blob_id(blob_id: &str, algorithm: &str) -> Result<()> {
    let prefix = format!("git-blob-{algorithm}:");
    let object_id = blob_id
        .strip_prefix(&prefix)
        .context("Git blob ID has an unexpected algorithm prefix")?;
    validate_git_oid(object_id, algorithm)
}

fn validate_git_oid(oid: &str, algorithm: &str) -> Result<()> {
    let expected_length = match algorithm {
        "sha1" => 40,
        "sha256" => 64,
        _ => bail!("unsupported Git object format {algorithm:?}"),
    };
    if oid.len() != expected_length || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("object ID has an invalid length or encoding");
    }
    Ok(())
}

pub fn evaluate(records: &[DatasetRecord], baseline: BaselineKind) -> Result<EvaluationReport> {
    let predictions = records
        .iter()
        .map(|record| predict(&record.observation, baseline))
        .collect::<Result<Vec<_>>>()?;
    evaluate_predictions(records, &predictions, baseline.id())
}

pub fn evaluate_predictions(
    records: &[DatasetRecord],
    predictions: &[Partition],
    predictor_id: &str,
) -> Result<EvaluationReport> {
    if records.len() != predictions.len() {
        bail!(
            "prediction count {} does not match evaluation record count {}",
            predictions.len(),
            records.len()
        );
    }

    let low_value_profile = validate_record_set(records, "evaluation")?;
    let mut sample_metrics = Vec::with_capacity(records.len());
    for (record, predicted) in records.iter().zip(predictions) {
        let target = target_partition(record)?;
        sample_metrics.push(score_sample(record, &target, predicted)?);
    }

    Ok(build_report(
        sample_metrics,
        predictor_id,
        low_value_profile,
    ))
}

pub fn evaluate_nearest_neighbor(
    training: &[DatasetRecord],
    evaluation: &[DatasetRecord],
) -> Result<EvaluationReport> {
    let training_low_value_profile = validate_record_set(training, "training")?;
    let evaluation_low_value_profile = validate_record_set(evaluation, "evaluation")?;
    if training_low_value_profile != evaluation_low_value_profile {
        bail!(
            "training/evaluation low-value profiles differ: {:?} vs {:?}",
            training_low_value_profile,
            evaluation_low_value_profile
        );
    }

    let training_ids: BTreeSet<&str> = training
        .iter()
        .map(|record| record.sample_id.as_str())
        .collect();
    for record in evaluation {
        if training_ids.contains(record.sample_id.as_str()) {
            bail!(
                "training/evaluation sample_id overlap is not allowed: {:?}",
                record.sample_id
            );
        }
    }

    let mut training_commits = BTreeSet::new();
    for record in training {
        training_commits.extend(leakage_commit_oids(record, "training")?);
    }
    for record in evaluation {
        for oid in leakage_commit_oids(record, "evaluation")? {
            if training_commits.contains(oid) {
                bail!("training/evaluation historical commit overlap is not allowed: {oid}");
            }
        }
    }

    let training_observations: Vec<&Observation> =
        training.iter().map(|record| &record.observation).collect();
    let mut sample_metrics = Vec::with_capacity(evaluation.len());
    for record in evaluation {
        let neighbor_index =
            nearest_observation_index(&record.observation, &training_observations)?;
        let neighbor = &training[neighbor_index];
        let predicted =
            transfer_partition(&record.observation, &neighbor.observation, &neighbor.target)?;
        let target = target_partition(record)?;
        sample_metrics.push(score_sample(record, &target, &predicted)?);
    }

    Ok(build_report(
        sample_metrics,
        NEAREST_NEIGHBOR_BASELINE,
        evaluation_low_value_profile,
    ))
}

pub fn evaluate_timed(
    records: &[DatasetRecord],
    baseline: BaselineKind,
) -> Result<TimedBaselineReport> {
    timed_report(baseline.id(), || evaluate(records, baseline))
}

pub fn evaluate_nearest_neighbor_timed(
    training: &[DatasetRecord],
    evaluation: &[DatasetRecord],
) -> Result<TimedBaselineReport> {
    timed_report(NEAREST_NEIGHBOR_BASELINE, || {
        evaluate_nearest_neighbor(training, evaluation)
    })
}

pub fn evaluate_all_baselines(
    training: &[DatasetRecord],
    evaluation: &[DatasetRecord],
) -> Result<Vec<TimedBaselineReport>> {
    let mut reports = Vec::with_capacity(4);
    for baseline in [
        BaselineKind::SingleGroup,
        BaselineKind::Singleton,
        BaselineKind::ParentDirectory,
    ] {
        reports.push(evaluate_timed(evaluation, baseline)?);
    }
    reports.push(evaluate_nearest_neighbor_timed(training, evaluation)?);

    let expected_sample_ids: Vec<&str> = reports[0]
        .report
        .samples
        .iter()
        .map(|sample| sample.sample_id.as_str())
        .collect();
    if reports.iter().any(|run| {
        run.report
            .samples
            .iter()
            .map(|sample| sample.sample_id.as_str())
            .ne(expected_sample_ids.iter().copied())
    }) {
        bail!("baseline comparison produced inconsistent evaluation sample IDs");
    }
    Ok(reports)
}

fn timed_report(
    baseline: &str,
    evaluate: impl FnOnce() -> Result<EvaluationReport>,
) -> Result<TimedBaselineReport> {
    let started = Instant::now();
    let report = evaluate()?;
    Ok(TimedBaselineReport {
        baseline: baseline.to_owned(),
        elapsed_milliseconds: started.elapsed().as_secs_f64() * 1_000.0,
        report,
    })
}

fn window_commit_oids<'a>(record: &'a DatasetRecord, label: &str) -> Result<Vec<&'a str>> {
    let values = record
        .provenance
        .get("window_commit_oids")
        .and_then(Value::as_array)
        .with_context(|| {
            format!(
                "{label} record {:?} is missing provenance.window_commit_oids",
                record.sample_id
            )
        })?;
    if values.is_empty() {
        bail!(
            "{label} record {:?} has an empty provenance.window_commit_oids",
            record.sample_id
        );
    }

    let mut seen = BTreeSet::new();
    let mut result = Vec::with_capacity(values.len());
    for value in values {
        let oid = value.as_str().with_context(|| {
            format!(
                "{label} record {:?} has a non-string window commit OID",
                record.sample_id
            )
        })?;
        if oid.is_empty() || !seen.insert(oid) {
            bail!(
                "{label} record {:?} has an empty or duplicate window commit OID",
                record.sample_id
            );
        }
        result.push(oid);
    }
    Ok(result)
}

fn leakage_commit_oids<'a>(record: &'a DatasetRecord, label: &str) -> Result<BTreeSet<&'a str>> {
    let mut result: BTreeSet<&str> = window_commit_oids(record, label)?.into_iter().collect();
    for group in &record.target.groups {
        for oid in &group.source_commit_oids {
            result.insert(oid.as_str());
        }
    }
    Ok(result)
}

fn build_report(
    sample_metrics: Vec<SampleMetrics>,
    predictor_id: &str,
    low_value_profile: String,
) -> EvaluationReport {
    let aggregate = aggregate_metrics(sample_metrics.iter().collect());
    let by_path_count = segment(&sample_metrics, |sample| {
        path_count_bucket(sample.path_count)
    });
    let by_target_group_count = segment(&sample_metrics, |sample| {
        target_group_bucket(sample.target_group_count)
    });
    let by_binary_presence = segment(&sample_metrics, |sample| {
        if sample.has_binary {
            "binary-present"
        } else {
            "text-only"
        }
    });
    let by_low_value_presence = segment(&sample_metrics, |sample| {
        if sample.has_low_value {
            "low-value-present"
        } else {
            "no-low-value"
        }
    });
    let by_change_size = segment(&sample_metrics, |sample| {
        change_size_bucket(sample.textual_change_lines)
    });

    EvaluationReport {
        schema: "predictive.baseline-report/v1",
        baseline: predictor_id.to_owned(),
        observation_schema: "change.observation/v1",
        feature_profile: "structural-v1",
        low_value_profile,
        sample_count: sample_metrics.len(),
        aggregate,
        by_path_count,
        by_target_group_count,
        by_binary_presence,
        by_low_value_presence,
        by_change_size,
        samples: sample_metrics,
    }
}

pub fn validate_records(records: &[DatasetRecord]) -> Result<()> {
    validate_record_set(records, "evaluation").map(|_| ())
}

pub fn partition_from_groups(
    observation: &Observation,
    groups: &[Vec<String>],
) -> Result<Partition> {
    validate_observation(observation)?;
    if groups.is_empty() {
        bail!("prediction contains no groups");
    }

    let index_by_id: BTreeMap<&str, usize> = observation
        .paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.id.as_str(), index))
        .collect();
    let mut labels = vec![usize::MAX; observation.paths.len()];

    for (group_index, group) in groups.iter().enumerate() {
        if group.is_empty() {
            bail!("prediction contains an empty group");
        }
        for id in group {
            let index = *index_by_id
                .get(id.as_str())
                .with_context(|| format!("prediction references unknown path ID {id:?}"))?;
            if labels[index] != usize::MAX {
                bail!("prediction assigns path ID {id:?} more than once");
            }
            labels[index] = group_index;
        }
    }

    if labels.contains(&usize::MAX) {
        bail!("prediction does not cover every observation path ID exactly once");
    }
    Ok(Partition { labels })
}

/// Predict from the observation only.
///
/// The signature intentionally makes record identity, target labels, and
/// provenance unavailable to the baseline implementation.
pub fn predict(observation: &Observation, baseline: BaselineKind) -> Result<Partition> {
    validate_observation(observation)?;
    match baseline {
        BaselineKind::SingleGroup => Ok(Partition {
            labels: vec![0; observation.paths.len()],
        }),
        BaselineKind::Singleton => Ok(Partition {
            labels: (0..observation.paths.len()).collect(),
        }),
        BaselineKind::ParentDirectory => parent_directory_partition(observation),
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ParentDirectoryKey {
    Root,
    Directory(String),
    Opaque(String),
}

fn parent_directory_partition(observation: &Observation) -> Result<Partition> {
    let mut group_by_key: BTreeMap<ParentDirectoryKey, usize> = BTreeMap::new();
    let mut labels = Vec::with_capacity(observation.paths.len());

    for path in &observation.paths {
        let key = match path.path.encoding.as_str() {
            "utf8" => match path.path.value.rsplit_once('/') {
                Some((parent, _)) if !parent.is_empty() => {
                    ParentDirectoryKey::Directory(parent.to_owned())
                }
                _ => ParentDirectoryKey::Root,
            },
            "base64" => {
                // V1 preserves non-UTF-8 bytes but does not expose decoded path
                // topology as a feature. Treat an opaque path as a singleton
                // rather than learning from its encoded representation.
                ParentDirectoryKey::Opaque(path.id.clone())
            }
            other => bail!("unsupported path encoding {other:?} in observation"),
        };

        let next = group_by_key.len();
        let group = *group_by_key.entry(key).or_insert(next);
        labels.push(group);
    }

    Ok(Partition { labels })
}

fn validate_record_set(records: &[DatasetRecord], label: &str) -> Result<String> {
    if records.is_empty() {
        bail!("{label} dataset requires at least one record");
    }

    let mut seen_sample_ids = BTreeSet::new();
    let mut expected_low_value_profile: Option<&str> = None;
    for record in records {
        validate_record(record)?;
        if !seen_sample_ids.insert(record.sample_id.as_str()) {
            bail!("duplicate {label} dataset sample_id {:?}", record.sample_id);
        }

        let profile = record_low_value_profile(record, label)?;
        match expected_low_value_profile {
            Some(expected) if expected != profile => {
                bail!("{label} dataset mixes low-value profiles {expected:?} and {profile:?}");
            }
            None => expected_low_value_profile = Some(profile),
            _ => {}
        }
    }

    Ok(expected_low_value_profile
        .expect("non-empty record set has a profile")
        .to_owned())
}

fn record_low_value_profile<'a>(record: &'a DatasetRecord, label: &str) -> Result<&'a str> {
    let profile = record
        .provenance
        .get("extraction")
        .and_then(Value::as_object)
        .and_then(|extraction| extraction.get("low_value_profile"))
        .and_then(Value::as_str)
        .with_context(|| {
            format!(
                "{label} record {:?} is missing provenance.extraction.low_value_profile",
                record.sample_id
            )
        })?;
    if profile.is_empty() {
        bail!(
            "{label} record {:?} has an empty low-value profile",
            record.sample_id
        );
    }
    Ok(profile)
}

fn nearest_observation_index(
    observation: &Observation,
    training: &[&Observation],
) -> Result<usize> {
    validate_observation(observation)?;
    if training.is_empty() {
        bail!("nearest-neighbor training set is empty");
    }

    let mut best: Option<(u64, ObservationSignature, usize)> = None;
    for (index, candidate) in training.iter().enumerate() {
        validate_observation(candidate)?;
        let distance = observation_distance(observation, candidate);
        let signature = observation_signature(candidate);
        let current = (distance, signature, index);
        let replace = match &best {
            Some(best) => current < *best,
            None => true,
        };
        if replace {
            best = Some(current);
        }
    }
    Ok(best.expect("non-empty training set").2)
}

fn observation_distance(left: &Observation, right: &Observation) -> u64 {
    let left_signature = observation_signature(left);
    let right_signature = observation_signature(right);

    let mut distance = (left.paths.len().abs_diff(right.paths.len()) as u64) * 8;
    distance += left_signature.binary.abs_diff(right_signature.binary) as u64 * 3;
    distance += left_signature.low_value.abs_diff(right_signature.low_value) as u64 * 3;
    distance += left_signature
        .change_bucket
        .abs_diff(right_signature.change_bucket) as u64
        * 2;

    let statuses: BTreeSet<&str> = left_signature
        .status_counts
        .keys()
        .chain(right_signature.status_counts.keys())
        .map(String::as_str)
        .collect();
    for status in statuses {
        let left_count = left_signature
            .status_counts
            .get(status)
            .copied()
            .unwrap_or(0);
        let right_count = right_signature
            .status_counts
            .get(status)
            .copied()
            .unwrap_or(0);
        distance += left_count.abs_diff(right_count) as u64 * 2;
    }

    let suffixes: BTreeSet<&str> = left_signature
        .suffix_counts
        .keys()
        .chain(right_signature.suffix_counts.keys())
        .map(String::as_str)
        .collect();
    for suffix in suffixes {
        let left_count = left_signature
            .suffix_counts
            .get(suffix)
            .copied()
            .unwrap_or(0);
        let right_count = right_signature
            .suffix_counts
            .get(suffix)
            .copied()
            .unwrap_or(0);
        distance += left_count.abs_diff(right_count) as u64;
    }

    distance
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ObservationSignature {
    binary: usize,
    low_value: usize,
    change_bucket: usize,
    status_counts: BTreeMap<String, usize>,
    suffix_counts: BTreeMap<String, usize>,
}

fn observation_signature(observation: &Observation) -> ObservationSignature {
    let mut status_counts = BTreeMap::new();
    let mut suffix_counts = BTreeMap::new();
    let mut binary = 0usize;
    let mut low_value = 0usize;
    let mut change_lines = 0usize;

    for path in &observation.paths {
        *status_counts.entry(path.status.clone()).or_default() += 1;
        if let Some(suffix) = &path.suffix {
            *suffix_counts.entry(suffix.clone()).or_default() += 1;
        }
        binary += usize::from(path.binary);
        low_value += usize::from(path.low_value);
        if let (Some(additions), Some(deletions)) = (path.additions, path.deletions) {
            change_lines = change_lines.saturating_add(additions.saturating_add(deletions));
        }
    }

    ObservationSignature {
        binary,
        low_value,
        change_bucket: change_bucket_index(change_lines),
        status_counts,
        suffix_counts,
    }
}

fn transfer_partition(
    evaluation: &Observation,
    training: &Observation,
    target: &Target,
) -> Result<Partition> {
    validate_observation(evaluation)?;
    validate_observation(training)?;

    let training_by_id: BTreeMap<&str, &PathObservation> = training
        .paths
        .iter()
        .map(|path| (path.id.as_str(), path))
        .collect();

    let mut prototypes: Vec<Vec<&PathObservation>> = Vec::with_capacity(target.groups.len());
    for group in &target.groups {
        if group.paths.is_empty() {
            bail!("nearest-neighbor source target contains an empty group");
        }
        let mut paths = Vec::with_capacity(group.paths.len());
        for id in &group.paths {
            let path = training_by_id.get(id.as_str()).with_context(|| {
                format!("nearest-neighbor source target references unknown path ID {id:?}")
            })?;
            paths.push(*path);
        }
        prototypes.push(paths);
    }
    if prototypes.is_empty() {
        bail!("nearest-neighbor source target contains no groups");
    }

    let mut labels = Vec::with_capacity(evaluation.paths.len());
    for path in &evaluation.paths {
        let mut best_group = 0usize;
        let mut best_score = i32::MIN;
        for (group_index, prototype) in prototypes.iter().enumerate() {
            let score = prototype
                .iter()
                .map(|candidate| path_similarity(path, candidate))
                .max()
                .unwrap_or(i32::MIN);
            if score > best_score {
                best_score = score;
                best_group = group_index;
            }
        }
        labels.push(best_group);
    }

    Ok(Partition {
        labels: canonicalize_labels(labels),
    })
}

fn path_similarity(left: &PathObservation, right: &PathObservation) -> i32 {
    let mut score = 0i32;
    if left.suffix.is_some() && left.suffix == right.suffix {
        score += 8;
    }
    if parent_leaf(left) == parent_leaf(right) && parent_leaf(left).is_some() {
        score += 6;
    }
    if left.status == right.status {
        score += 4;
    }
    if left.binary == right.binary {
        score += 2;
    }
    if left.low_value == right.low_value {
        score += 2;
    }
    score += 3i32.saturating_sub(left.path_depth.abs_diff(right.path_depth).min(3) as i32);
    if path_change_bucket(left) == path_change_bucket(right) {
        score += 1;
    }
    score
}

fn parent_leaf(path: &PathObservation) -> Option<&str> {
    if path.path.encoding != "utf8" {
        return None;
    }
    let (parent, _) = path.path.value.rsplit_once('/')?;
    parent.rsplit('/').next().filter(|value| !value.is_empty())
}

fn path_change_bucket(path: &PathObservation) -> usize {
    match (path.additions, path.deletions) {
        (Some(additions), Some(deletions)) => {
            change_bucket_index(additions.saturating_add(deletions))
        }
        _ => 0,
    }
}

fn change_bucket_index(lines: usize) -> usize {
    match lines {
        0..=20 => 0,
        21..=100 => 1,
        101..=500 => 2,
        _ => 3,
    }
}

fn canonicalize_labels(labels: Vec<usize>) -> Vec<usize> {
    let mut remap = BTreeMap::new();
    let mut next = 0usize;
    labels
        .into_iter()
        .map(|label| {
            *remap.entry(label).or_insert_with(|| {
                let assigned = next;
                next += 1;
                assigned
            })
        })
        .collect()
}

fn validate_record(record: &DatasetRecord) -> Result<()> {
    if record.schema != "predictive.dataset-record/v1" {
        bail!("unsupported dataset record schema {:?}", record.schema);
    }
    if record.sample_id.is_empty() {
        bail!("dataset record has an empty sample_id");
    }
    validate_observation(&record.observation)?;
    if record.target.schema != "commit.structure/v1" {
        bail!("unsupported target schema {:?}", record.target.schema);
    }

    let observation_ids: BTreeSet<&str> = record
        .observation
        .paths
        .iter()
        .map(|path| path.id.as_str())
        .collect();
    if observation_ids.len() != record.observation.paths.len() {
        bail!("observation contains duplicate path IDs");
    }

    let mut target_ids = BTreeSet::new();
    let mut target_group_ids = BTreeSet::new();
    for group in &record.target.groups {
        if group.id.is_empty() || !target_group_ids.insert(group.id.as_str()) {
            bail!("target contains an empty or duplicate group ID");
        }
        if group.paths.is_empty() {
            bail!("target contains an empty group");
        }
        if group.source_commit_oids.is_empty() {
            bail!("target group {:?} has no source commit OIDs", group.id);
        }
        let mut source_commit_oids = BTreeSet::new();
        for oid in &group.source_commit_oids {
            if oid.is_empty() || !source_commit_oids.insert(oid.as_str()) {
                bail!(
                    "target group {:?} has an empty or duplicate source commit OID",
                    group.id
                );
            }
        }
        for id in &group.paths {
            if !observation_ids.contains(id.as_str()) {
                bail!("target references unknown observation path ID {id:?}");
            }
            if !target_ids.insert(id.as_str()) {
                bail!("target assigns observation path ID {id:?} more than once");
            }
        }
    }
    if target_ids != observation_ids {
        bail!("target does not cover every observation path ID exactly once");
    }

    Ok(())
}

fn validate_observation(observation: &Observation) -> Result<()> {
    if observation.schema != "change.observation/v1" {
        bail!("unsupported observation schema {:?}", observation.schema);
    }
    if observation.feature_profile != "structural-v1" {
        bail!(
            "unsupported predictive feature profile {:?}",
            observation.feature_profile
        );
    }
    if observation.paths.is_empty() {
        bail!("observation has no paths");
    }

    let mut ids = BTreeSet::new();
    for path in &observation.paths {
        if path.id.is_empty() || !ids.insert(path.id.as_str()) {
            bail!("observation contains an empty or duplicate path ID");
        }
        if path.path.value.is_empty() {
            bail!("observation path {:?} has an empty encoded value", path.id);
        }
        if path.path.encoding != "utf8" && path.path.encoding != "base64" {
            bail!(
                "observation path {:?} uses unsupported encoding {:?}",
                path.id,
                path.path.encoding
            );
        }
        let additions_missing = path.additions.is_none();
        let deletions_missing = path.deletions.is_none();
        if additions_missing != deletions_missing
            || path.binary != (additions_missing && deletions_missing)
        {
            bail!(
                "observation path {:?} has inconsistent binary/numstat fields",
                path.id
            );
        }
        if !matches!(
            path.status.as_str(),
            "added" | "modified" | "deleted" | "type_changed"
        ) {
            bail!(
                "observation path {:?} has unsupported status {:?}",
                path.id,
                path.status
            );
        }
        if path.path_depth == 0 {
            bail!("observation path {:?} has zero path depth", path.id);
        }
        validate_suffix(path)?;
    }
    Ok(())
}

fn validate_suffix(path: &PathObservation) -> Result<()> {
    match path.path.encoding.as_str() {
        "utf8" => {
            let expected = utf8_path_suffix(&path.path.value);
            if path.suffix.as_deref() != expected {
                bail!(
                    "observation path {:?} has inconsistent suffix {:?}; expected {:?}",
                    path.id,
                    path.suffix,
                    expected
                );
            }
        }
        "base64" => {
            if let Some(suffix) = path.suffix.as_deref()
                && (suffix.len() < 2
                    || !suffix.starts_with('.')
                    || suffix.contains('/')
                    || suffix.contains('\0'))
            {
                bail!(
                    "observation path {:?} has malformed opaque-path suffix {:?}",
                    path.id,
                    suffix
                );
            }
        }
        _ => unreachable!("path encoding was validated before suffix validation"),
    }
    Ok(())
}

fn utf8_path_suffix(path: &str) -> Option<&str> {
    let name = path.rsplit('/').next()?;
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 == name.len() {
        return None;
    }
    Some(&name[dot..])
}

fn target_partition(record: &DatasetRecord) -> Result<Partition> {
    let index_by_id: BTreeMap<&str, usize> = record
        .observation
        .paths
        .iter()
        .enumerate()
        .map(|(index, path)| (path.id.as_str(), index))
        .collect();

    let mut labels = vec![usize::MAX; record.observation.paths.len()];
    for (group_index, group) in record.target.groups.iter().enumerate() {
        for id in &group.paths {
            let index = *index_by_id
                .get(id.as_str())
                .with_context(|| format!("target references unknown path ID {id:?}"))?;
            if labels[index] != usize::MAX {
                bail!("target assigns path ID {id:?} more than once");
            }
            labels[index] = group_index;
        }
    }
    if labels.contains(&usize::MAX) {
        bail!("target leaves at least one observation path unassigned");
    }
    Ok(Partition { labels })
}

fn score_sample(
    record: &DatasetRecord,
    target: &Partition,
    predicted: &Partition,
) -> Result<SampleMetrics> {
    if target.labels.len() != predicted.labels.len()
        || target.labels.len() != record.observation.paths.len()
    {
        bail!("partition length does not match observation path count");
    }

    let pair_counts = pair_counts(target, predicted);
    let exact_partition_match = same_partition(target, predicted);
    let adjusted_rand_index = adjusted_rand_index(target, predicted, exact_partition_match);

    let textual_change_lines = record
        .observation
        .paths
        .iter()
        .filter_map(|path| Some(path.additions?.saturating_add(path.deletions?)))
        .fold(0usize, usize::saturating_add);
    let has_binary = record.observation.paths.iter().any(|path| path.binary);
    let has_low_value = record.observation.paths.iter().any(|path| path.low_value);

    Ok(SampleMetrics {
        sample_id: record.sample_id.clone(),
        path_count: record.observation.paths.len(),
        target_group_count: target.group_count(),
        predicted_group_count: predicted.group_count(),
        group_count_abs_error: target.group_count().abs_diff(predicted.group_count()),
        pair_counts,
        pairwise_precision: pair_counts.precision(),
        pairwise_recall: pair_counts.recall(),
        pairwise_f1: pair_counts.f1(),
        adjusted_rand_index,
        exact_partition_match,
        has_binary,
        has_low_value,
        textual_change_lines,
    })
}

fn partition_counts(target: &Partition, predicted: &Partition) -> PartitionCounts {
    let mut contingency = BTreeMap::new();
    let mut target_sizes = BTreeMap::new();
    let mut predicted_sizes = BTreeMap::new();
    for (&target_label, &predicted_label) in target.labels.iter().zip(&predicted.labels) {
        *contingency
            .entry((target_label, predicted_label))
            .or_default() += 1;
        *target_sizes.entry(target_label).or_default() += 1;
        *predicted_sizes.entry(predicted_label).or_default() += 1;
    }
    PartitionCounts {
        contingency,
        target_sizes,
        predicted_sizes,
        total: target.labels.len() as u64,
    }
}

fn pair_counts(target: &Partition, predicted: &Partition) -> PairCounts {
    let counts = partition_counts(target, predicted);
    let true_positive = counts
        .contingency
        .values()
        .map(|&size| choose_two(size))
        .fold(0u64, u64::saturating_add);
    let target_same = counts
        .target_sizes
        .values()
        .map(|&size| choose_two(size))
        .fold(0u64, u64::saturating_add);
    let predicted_same = counts
        .predicted_sizes
        .values()
        .map(|&size| choose_two(size))
        .fold(0u64, u64::saturating_add);
    let false_positive = predicted_same.saturating_sub(true_positive);
    let false_negative = target_same.saturating_sub(true_positive);
    let total_pairs = choose_two(counts.total);
    let true_negative = total_pairs.saturating_sub(
        true_positive
            .saturating_add(false_positive)
            .saturating_add(false_negative),
    );

    PairCounts {
        true_positive,
        false_positive,
        false_negative,
        true_negative,
    }
}

fn same_partition(left: &Partition, right: &Partition) -> bool {
    if left.labels.len() != right.labels.len() {
        return false;
    }

    let mut left_to_right = BTreeMap::new();
    let mut right_to_left = BTreeMap::new();
    for (&left_label, &right_label) in left.labels.iter().zip(&right.labels) {
        if let Some(mapped) = left_to_right.insert(left_label, right_label)
            && mapped != right_label
        {
            return false;
        }
        if let Some(mapped) = right_to_left.insert(right_label, left_label)
            && mapped != left_label
        {
            return false;
        }
    }
    true
}

fn adjusted_rand_index(target: &Partition, predicted: &Partition, exact: bool) -> f64 {
    let counts = partition_counts(target, predicted);
    if counts.total < 2 {
        return if exact { 1.0 } else { 0.0 };
    }

    let sum_cells: f64 = counts
        .contingency
        .values()
        .map(|&size| choose_two(size) as f64)
        .sum();
    let sum_target: f64 = counts
        .target_sizes
        .values()
        .map(|&size| choose_two(size) as f64)
        .sum();
    let sum_predicted: f64 = counts
        .predicted_sizes
        .values()
        .map(|&size| choose_two(size) as f64)
        .sum();
    let total_pairs = choose_two(counts.total) as f64;
    let expected = sum_target * sum_predicted / total_pairs;
    let maximum = 0.5 * (sum_target + sum_predicted);
    let denominator = maximum - expected;
    if denominator.abs() < f64::EPSILON {
        if exact { 1.0 } else { 0.0 }
    } else {
        (sum_cells - expected) / denominator
    }
}

fn choose_two(value: u64) -> u64 {
    value.saturating_mul(value.saturating_sub(1)) / 2
}

fn aggregate_metrics(samples: Vec<&SampleMetrics>) -> AggregateMetrics {
    if samples.is_empty() {
        return AggregateMetrics {
            samples: 0,
            pair_counts: PairCounts::default(),
            pairwise_precision: None,
            pairwise_recall: None,
            pairwise_f1: None,
            mean_adjusted_rand_index: 0.0,
            exact_partition_match_rate: 0.0,
            mean_group_count_abs_error: 0.0,
        };
    }

    let mut pairs = PairCounts::default();
    let mut ari = 0.0;
    let mut exact = 0usize;
    let mut group_error = 0usize;
    for sample in &samples {
        pairs.add(sample.pair_counts);
        ari += sample.adjusted_rand_index;
        exact += usize::from(sample.exact_partition_match);
        group_error += sample.group_count_abs_error;
    }
    let count = samples.len() as f64;
    AggregateMetrics {
        samples: samples.len(),
        pair_counts: pairs,
        pairwise_precision: pairs.precision(),
        pairwise_recall: pairs.recall(),
        pairwise_f1: pairs.f1(),
        mean_adjusted_rand_index: ari / count,
        exact_partition_match_rate: exact as f64 / count,
        mean_group_count_abs_error: group_error as f64 / count,
    }
}

fn segment<F>(samples: &[SampleMetrics], key: F) -> Vec<SegmentMetrics>
where
    F: Fn(&SampleMetrics) -> &'static str,
{
    let mut groups: BTreeMap<&'static str, Vec<&SampleMetrics>> = BTreeMap::new();
    for sample in samples {
        groups.entry(key(sample)).or_default().push(sample);
    }
    groups
        .into_iter()
        .map(|(segment, samples)| SegmentMetrics {
            segment: segment.to_owned(),
            metrics: aggregate_metrics(samples),
        })
        .collect()
}

fn path_count_bucket(count: usize) -> &'static str {
    match count {
        0..=1 => "1",
        2..=4 => "2-4",
        5..=8 => "5-8",
        9..=16 => "9-16",
        _ => "17+",
    }
}

fn target_group_bucket(count: usize) -> &'static str {
    match count {
        0..=1 => "1",
        2 => "2",
        3..=4 => "3-4",
        _ => "5+",
    }
}

fn change_size_bucket(lines: usize) -> &'static str {
    match lines {
        0..=20 => "0-20-lines",
        21..=100 => "21-100-lines",
        101..=500 => "101-500-lines",
        _ => "501+-lines",
    }
}

fn ratio(numerator: u64, denominator: u64) -> Option<f64> {
    (denominator != 0).then(|| numerator as f64 / denominator as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path(id: &str, value: &str) -> PathObservation {
        PathObservation {
            id: id.to_owned(),
            path: EncodedPath {
                encoding: "utf8".to_owned(),
                value: value.to_owned(),
            },
            status: "modified".to_owned(),
            binary: false,
            additions: Some(1),
            deletions: Some(0),
            path_depth: value.bytes().filter(|byte| *byte == b'/').count() + 1,
            suffix: value
                .rsplit_once('.')
                .map(|(_, suffix)| format!(".{suffix}")),
            low_value: false,
        }
    }

    fn record(groups: Vec<Vec<&str>>) -> DatasetRecord {
        DatasetRecord {
            schema: "predictive.dataset-record/v1".to_owned(),
            sample_id: "git-blob-sha1:test".to_owned(),
            observation: Observation {
                schema: "change.observation/v1".to_owned(),
                feature_profile: "structural-v1".to_owned(),
                paths: vec![
                    path("p0000", "src/a.rs"),
                    path("p0001", "src/b.rs"),
                    path("p0002", "docs/guide.md"),
                ],
            },
            target: Target {
                schema: "commit.structure/v1".to_owned(),
                groups: groups
                    .into_iter()
                    .enumerate()
                    .map(|(index, ids)| TargetGroup {
                        id: format!("g{index:04}"),
                        paths: ids.into_iter().map(ToOwned::to_owned).collect(),
                        source_commit_oids: vec![format!("c{index}")],
                    })
                    .collect(),
            },
            provenance: json!({
                "oid_algorithm": "sha1",
                "base_oid": "base",
                "tip_oid": "tip",
                "window_commit_oids": ["c0", "c1"],
                "extractor_version": "test",
                "extraction": {
                    "feature_profile": "structural-v1",
                    "low_value_profile": "git-autocommit-default-v2"
                }
            }),
        }
    }

    #[test]
    fn parent_directory_baseline_ignores_record_target_and_provenance() {
        let first = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        let mut second = record(vec![vec!["p0000"], vec!["p0001", "p0002"]]);

        second.sample_id = "different-record-id".to_owned();
        second.provenance = json!({"completely": "different"});
        second.target.groups.reverse();

        let first_prediction = predict(&first.observation, BaselineKind::ParentDirectory).unwrap();
        let second_prediction =
            predict(&second.observation, BaselineKind::ParentDirectory).unwrap();

        assert_eq!(first_prediction, second_prediction);
    }

    #[test]
    fn root_parent_does_not_collide_with_literal_root_directory() {
        let observation = Observation {
            schema: "change.observation/v1".to_owned(),
            feature_profile: "structural-v1".to_owned(),
            paths: vec![
                path("p0000", "README.md"),
                path("p0001", "<root>/nested.md"),
            ],
        };

        let partition = predict(&observation, BaselineKind::ParentDirectory).unwrap();
        assert_eq!(partition.group_count(), 2);
        assert_ne!(partition.labels[0], partition.labels[1]);
    }

    #[test]
    fn invalid_suffix_is_rejected() {
        let mut record = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        record.observation.paths[0].suffix = Some(".md".to_owned());

        let error = evaluate(&[record], BaselineKind::ParentDirectory).unwrap_err();
        assert!(error.to_string().contains("inconsistent suffix"));
    }

    #[test]
    fn target_source_commit_oids_must_be_nonempty_and_unique() {
        let mut missing = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        missing.target.groups[0].source_commit_oids.clear();
        let error = evaluate(&[missing], BaselineKind::ParentDirectory).unwrap_err();
        assert!(error.to_string().contains("has no source commit OIDs"));

        let mut duplicate = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        duplicate.target.groups[0].source_commit_oids = vec!["c0".to_owned(), "c0".to_owned()];
        let error = evaluate(&[duplicate], BaselineKind::ParentDirectory).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("empty or duplicate source commit OID")
        );
    }

    #[test]
    fn pairwise_metrics_distinguish_sanity_extremes() {
        let record = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        let target = target_partition(&record).unwrap();

        let single = predict(&record.observation, BaselineKind::SingleGroup).unwrap();
        let single_counts = pair_counts(&target, &single);
        assert_eq!(single_counts.true_positive, 1);
        assert_eq!(single_counts.false_positive, 2);
        assert_eq!(single_counts.false_negative, 0);

        let singleton = predict(&record.observation, BaselineKind::Singleton).unwrap();
        let singleton_counts = pair_counts(&target, &singleton);
        assert_eq!(singleton_counts.true_positive, 0);
        assert_eq!(singleton_counts.false_positive, 0);
        assert_eq!(singleton_counts.false_negative, 1);
    }

    #[test]
    fn parent_directory_baseline_matches_directory_partition() {
        let record = record(vec![vec!["p0000", "p0001"], vec!["p0002"]]);
        let report = evaluate(&[record], BaselineKind::ParentDirectory).unwrap();
        assert_eq!(report.aggregate.exact_partition_match_rate, 1.0);
        assert_eq!(report.aggregate.mean_adjusted_rand_index, 1.0);
        assert_eq!(report.aggregate.mean_group_count_abs_error, 0.0);
    }

    #[test]
    fn invalid_target_coverage_is_rejected() {
        let record = record(vec![vec!["p0000"], vec!["p0001"]]);
        let error = evaluate(&[record], BaselineKind::ParentDirectory).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("target does not cover every observation path ID")
        );
    }

    #[test]
    fn pair_counts_scale_without_pair_enumeration() {
        let target = Partition {
            labels: (0..20_000).map(|index| index / 2).collect(),
        };
        let predicted = target.clone();

        let counts = pair_counts(&target, &predicted);
        assert_eq!(counts.true_positive, 10_000);
        assert_eq!(counts.false_positive, 0);
        assert_eq!(counts.false_negative, 0);
        assert_eq!(counts.true_negative, 199_980_000);
    }

    #[test]
    fn exact_partition_is_label_invariant() {
        let left = Partition {
            labels: vec![0, 0, 1, 1],
        };
        let right = Partition {
            labels: vec![7, 7, 3, 3],
        };
        assert!(same_partition(&left, &right));
        assert_eq!(adjusted_rand_index(&left, &right, true), 1.0);
    }

    #[test]
    fn strict_input_rejects_feature_schema_drift() {
        let raw = r#"{
          "schema":"predictive.dataset-record/v1",
          "sample_id":"id",
          "observation":{
            "schema":"change.observation/v1",
            "feature_profile":"structural-v1",
            "sample_id":"leak",
            "paths":[]
          },
          "target":{"schema":"commit.structure/v1","groups":[]},
          "provenance":{}
        }"#;
        let error = parse_jsonl(raw).unwrap_err();
        assert!(error.to_string().contains("invalid dataset JSON"));
    }
}

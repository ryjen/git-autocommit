#[path = "../research/predictive_baseline.rs"]
#[allow(dead_code)]
mod predictive_baseline;

use predictive_baseline::{
    BaselineKind, evaluate, evaluate_all_baselines, evaluate_nearest_neighbor, load_corpus,
    parse_jsonl, partition_from_groups, validate_records,
};
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

const DATASET: &str = r#"{"schema":"predictive.dataset-record/v1","sample_id":"git-blob-sha1:one","observation":{"schema":"change.observation/v1","feature_profile":"structural-v1","paths":[{"id":"p0000","path":{"encoding":"utf8","value":"src/a.rs"},"status":"modified","binary":false,"additions":3,"deletions":1,"path_depth":2,"suffix":".rs","low_value":false},{"id":"p0001","path":{"encoding":"utf8","value":"src/b.rs"},"status":"modified","binary":false,"additions":2,"deletions":0,"path_depth":2,"suffix":".rs","low_value":false},{"id":"p0002","path":{"encoding":"utf8","value":"docs/guide.md"},"status":"modified","binary":false,"additions":5,"deletions":2,"path_depth":2,"suffix":".md","low_value":false}]},"target":{"schema":"commit.structure/v1","groups":[{"id":"g0000","paths":["p0000","p0001"],"source_commit_oids":["c1"]},{"id":"g0001","paths":["p0002"],"source_commit_oids":["c2"]}]},"provenance":{"oid_algorithm":"sha1","base_oid":"base","tip_oid":"tip","window_commit_oids":["c1","c2"],"extractor_version":"test","extraction":{"feature_profile":"structural-v1","low_value_profile":"git-autocommit-default-v2"}}}
{"schema":"predictive.dataset-record/v1","sample_id":"git-blob-sha1:two","observation":{"schema":"change.observation/v1","feature_profile":"structural-v1","paths":[{"id":"p0000","path":{"encoding":"utf8","value":"Cargo.toml"},"status":"modified","binary":false,"additions":1,"deletions":1,"path_depth":1,"suffix":".toml","low_value":false},{"id":"p0001","path":{"encoding":"utf8","value":"Cargo.lock"},"status":"modified","binary":false,"additions":20,"deletions":10,"path_depth":1,"suffix":".lock","low_value":true}]},"target":{"schema":"commit.structure/v1","groups":[{"id":"g0000","paths":["p0000","p0001"],"source_commit_oids":["c3"]}]},"provenance":{"oid_algorithm":"sha1","base_oid":"base2","tip_oid":"tip2","window_commit_oids":["c3","c4"],"extractor_version":"test","extraction":{"feature_profile":"structural-v1","low_value_profile":"git-autocommit-default-v2"}}}"#;

#[test]
fn parent_directory_report_is_machine_readable_and_segmented() {
    let records = parse_jsonl(DATASET).unwrap();
    let report = evaluate(&records, BaselineKind::ParentDirectory).unwrap();

    assert_eq!(report.sample_count, 2);
    assert_eq!(report.baseline, "parent-directory/v1");
    assert_eq!(report.aggregate.samples, 2);
    assert!(!report.by_path_count.is_empty());
    assert!(!report.by_target_group_count.is_empty());
    assert!(!report.by_low_value_presence.is_empty());

    let value: Value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["schema"], "predictive.baseline-report/v1");
    assert_eq!(value["observation_schema"], "change.observation/v1");
    assert_eq!(value["feature_profile"], "structural-v1");
    assert_eq!(value["low_value_profile"], "git-autocommit-default-v2");
}

#[test]
fn duplicate_sample_ids_fail_closed() {
    let records = parse_jsonl(DATASET).unwrap();
    let duplicate = vec![records[0].clone(), records[0].clone()];
    let error = evaluate(&duplicate, BaselineKind::SingleGroup).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("duplicate evaluation dataset sample_id")
    );
}

#[test]
fn predicted_partition_requires_exact_path_coverage() {
    let records = parse_jsonl(DATASET).unwrap();
    validate_records(&records).unwrap();
    let observation = &records[0].observation;

    let groups = vec![
        vec!["p0000".to_owned(), "p0001".to_owned()],
        vec!["p0002".to_owned()],
    ];
    let partition = partition_from_groups(observation, &groups).unwrap();
    assert_eq!(partition.group_count(), 2);

    let error = partition_from_groups(observation, &[vec!["p0000".to_owned()]]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not cover every observation path")
    );
}

#[test]
fn sanity_baselines_are_both_reported_without_inventing_defined_precision() {
    let records = parse_jsonl(DATASET).unwrap();

    let single = evaluate(&records, BaselineKind::SingleGroup).unwrap();
    assert_eq!(single.baseline, "sanity-single-group/v1");
    assert!(single.aggregate.pairwise_precision.is_some());

    let singleton = evaluate(&records, BaselineKind::Singleton).unwrap();
    assert_eq!(singleton.baseline, "sanity-singleton/v1");
    assert_eq!(singleton.aggregate.pairwise_precision, None);
    assert_eq!(singleton.aggregate.pairwise_recall, Some(0.0));
}

#[test]
fn target_or_provenance_fields_inside_observation_are_rejected() {
    let leaked = DATASET.replacen(
        "\"feature_profile\":\"structural-v1\",",
        "\"feature_profile\":\"structural-v1\",\"sample_id\":\"forbidden\",",
        1,
    );
    let error = parse_jsonl(&leaked).unwrap_err();
    assert!(error.to_string().contains("invalid dataset JSON"));
}

#[test]
fn nearest_neighbor_requires_disjoint_training_and_evaluation_ids() {
    let records = parse_jsonl(DATASET).unwrap();
    let error = evaluate_nearest_neighbor(&records[..1], &records[..1]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("training/evaluation sample_id overlap")
    );
}

#[test]
fn nearest_neighbor_rejects_historical_commit_overlap() {
    let records = parse_jsonl(DATASET).unwrap();
    let training = vec![records[0].clone()];
    let mut evaluation = records[0].clone();
    evaluation.sample_id = "held-out-id-but-overlapping-history".to_owned();

    let error = evaluate_nearest_neighbor(&training, &[evaluation]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("training/evaluation historical commit overlap")
    );
}

#[test]
fn nearest_neighbor_rejects_target_source_history_overlap_even_if_window_is_spoofed() {
    let records = parse_jsonl(DATASET).unwrap();
    let training = vec![records[0].clone()];
    let mut evaluation = records[0].clone();
    evaluation.sample_id = "spoofed-window".to_owned();
    evaluation.provenance["window_commit_oids"] = serde_json::json!(["held-out-c1", "held-out-c2"]);

    let error = evaluate_nearest_neighbor(&training, &[evaluation]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("training/evaluation historical commit overlap")
    );
}

#[test]
fn nearest_neighbor_transfers_structure_without_provenance_features() {
    let records = parse_jsonl(DATASET).unwrap();
    let mut training = vec![records[0].clone()];
    let evaluation = vec![records[1].clone()];

    let first = evaluate_nearest_neighbor(&training, &evaluation).unwrap();
    assert_eq!(first.baseline, "nearest-neighbor-transfer/v1");
    assert_eq!(first.sample_count, 1);
    assert_eq!(first.low_value_profile, "git-autocommit-default-v2");
    assert_eq!(first.aggregate.exact_partition_match_rate, 1.0);

    training[0].sample_id = "changed-training-id".to_owned();
    training[0].provenance = serde_json::json!({
        "unrelated": "changed",
        "window_commit_oids": ["not-a-feature"],
        "extraction": {
            "low_value_profile": "git-autocommit-default-v2"
        }
    });
    let second = evaluate_nearest_neighbor(&training, &evaluation).unwrap();

    assert_eq!(
        first.samples[0].predicted_group_count,
        second.samples[0].predicted_group_count
    );
    assert_eq!(
        first.samples[0].exact_partition_match,
        second.samples[0].exact_partition_match
    );
}

#[test]
fn nearest_neighbor_rejects_profile_mismatch() {
    let records = parse_jsonl(DATASET).unwrap();
    let training = vec![records[0].clone()];
    let mut evaluation = vec![records[1].clone()];
    evaluation[0].provenance["extraction"]["low_value_profile"] =
        serde_json::json!("git-autocommit-default-v1");

    let error = evaluate_nearest_neighbor(&training, &evaluation).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("training/evaluation low-value profiles differ")
    );
}

#[test]
fn partial_numstat_fields_fail_closed() {
    let malformed = DATASET.replacen(
        "\"additions\":3,\"deletions\":1",
        "\"additions\":3,\"deletions\":null",
        1,
    );
    let records = parse_jsonl(&malformed).unwrap();
    let error = evaluate(&records, BaselineKind::SingleGroup).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("inconsistent binary/numstat fields")
    );
}

#[test]
fn textual_change_line_totals_saturate() {
    let large = DATASET.replacen(
        "\"additions\":3,\"deletions\":1",
        &format!("\"additions\":{},\"deletions\":1", usize::MAX),
        1,
    );
    let records = parse_jsonl(&large).unwrap();
    let report = evaluate(&records, BaselineKind::SingleGroup).unwrap();
    assert_eq!(report.samples[0].textual_change_lines, usize::MAX);
}

#[test]
fn mixed_low_value_profiles_fail_closed() {
    let records = parse_jsonl(DATASET).unwrap();
    let mut mixed = records.clone();
    mixed[1].provenance["extraction"]["low_value_profile"] =
        serde_json::json!("git-autocommit-default-v1");

    let error = evaluate(&mixed, BaselineKind::SingleGroup).unwrap_err();
    assert!(error.to_string().contains("mixes low-value profiles"));
}

#[test]
fn missing_low_value_profile_fails_closed() {
    let mut records = parse_jsonl(DATASET).unwrap();
    records[0].provenance["extraction"]
        .as_object_mut()
        .unwrap()
        .remove("low_value_profile");

    let error = evaluate(&records, BaselineKind::SingleGroup).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("missing provenance.extraction.low_value_profile")
    );
}

#[test]
fn nearest_neighbor_ties_do_not_use_exact_path_identity() {
    let records = parse_jsonl(DATASET).unwrap();
    let mut training = vec![records[0].clone(), records[0].clone()];
    training[0].sample_id = "train-first".to_owned();
    training[1].sample_id = "train-second".to_owned();

    for path in &mut training[0].observation.paths {
        path.path.value = format!("zzz/{}", path.path.value);
        path.path_depth += 1;
    }
    for path in &mut training[1].observation.paths {
        path.path.value = format!("aaa/{}", path.path.value);
        path.path_depth += 1;
    }

    training[1].target.groups[0].paths.push("p0002".to_owned());
    training[1].target.groups.truncate(1);

    let mut evaluation = records[0].clone();
    evaluation.sample_id = "evaluation".to_owned();
    evaluation.provenance["window_commit_oids"] = serde_json::json!(["held-out-c1", "held-out-c2"]);
    for (index, group) in evaluation.target.groups.iter_mut().enumerate() {
        group.source_commit_oids = vec![format!("held-out-source-{index}")];
    }

    let report = evaluate_nearest_neighbor(&training, &[evaluation]).unwrap();
    assert_eq!(report.samples[0].predicted_group_count, 2);
}

#[test]
fn all_baselines_report_the_same_held_out_sample_ids() {
    let records = parse_jsonl(DATASET).unwrap();
    let reports = evaluate_all_baselines(&records[..1], &records[1..]).unwrap();

    assert_eq!(reports.len(), 4);
    let expected = vec!["git-blob-sha1:two"];
    for run in reports {
        assert_eq!(
            run.report
                .samples
                .iter()
                .map(|sample| sample.sample_id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn corpus_manifest_loads_with_digest_and_split_provenance() {
    let fixture = CorpusFixture::new();
    let corpus = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"]).unwrap();
    let manifest_bytes = std::fs::read(&fixture.manifest_path).unwrap();

    assert_eq!(
        corpus.provenance.manifest_digest,
        format!("git-blob-sha1:{}", git_hash(&fixture.repo, &manifest_bytes))
    );
    let split = &corpus.splits["train"];
    assert_eq!(split.records.len(), 1);
    assert_eq!(split.provenance.sample_count, 1);
    assert_eq!(split.provenance.exclusions["invalid"], 0);
}

#[test]
fn corpus_loader_rejects_tampered_split_blob() {
    let fixture = CorpusFixture::new();
    std::fs::OpenOptions::new()
        .append(true)
        .open(fixture.corpus_dir.join("train.jsonl"))
        .unwrap()
        .write_all(b"\n")
        .unwrap();

    let error = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"])
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("blob ID does not match the manifest")
    );
}

#[test]
fn corpus_loader_rejects_manifest_sample_count_mismatch() {
    let fixture = CorpusFixture::new();
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&fixture.manifest_path).unwrap()).unwrap();
    manifest["splits"][0]["sample_count"] = serde_json::json!(2);
    manifest["splits"][0]["candidate_windows"] = serde_json::json!(2);
    manifest["total_samples"] = serde_json::json!(4);
    std::fs::write(
        &fixture.manifest_path,
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    let error = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"])
        .err()
        .unwrap();
    assert!(error.to_string().contains("manifest declares 2"));
}

#[test]
fn corpus_loader_rejects_split_profile_mismatch() {
    let fixture = CorpusFixture::new();
    let train_path = fixture.corpus_dir.join("train.jsonl");
    let train = std::fs::read_to_string(&train_path).unwrap();
    let train = train.replace("git-autocommit-default-v2", "git-autocommit-default-v1");
    std::fs::write(&train_path, &train).unwrap();

    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&fixture.manifest_path).unwrap()).unwrap();
    manifest["splits"][0]["blob_id"] = serde_json::json!(format!(
        "git-blob-sha1:{}",
        git_hash(&fixture.repo, train.as_bytes())
    ));
    std::fs::write(
        &fixture.manifest_path,
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    let error = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"])
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("low_value_profile does not match")
    );
}

#[test]
fn rejects_rehashed_future_records_in_train() {
    let fixture = CorpusFixture::new();
    let mut data: Value =
        serde_json::from_slice(&std::fs::read(&fixture.manifest_path).unwrap()).unwrap();
    let dir = &fixture.corpus_dir;
    std::fs::copy(dir.join("test.jsonl"), dir.join("train.jsonl")).unwrap();
    data["splits"][0]["blob_id"] = data["splits"][2]["blob_id"].clone();
    std::fs::write(&fixture.manifest_path, data.to_string()).unwrap();
    let error = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"])
        .err()
        .unwrap();
    assert!(error.to_string().contains("outside declared split"));
}

#[test]
fn rejects_contradictory_corpus_policy() {
    let fixture = CorpusFixture::new();
    let mut data: Value =
        serde_json::from_slice(&std::fs::read(&fixture.manifest_path).unwrap()).unwrap();
    data["extraction"]["max_paths"] = serde_json::json!(1);
    std::fs::write(&fixture.manifest_path, data.to_string()).unwrap();
    let error = load_corpus(&fixture.manifest_path, &fixture.repo, &["train"])
        .err()
        .unwrap();
    assert!(error.to_string().contains("extraction policy"));
}

struct CorpusFixture {
    _temp_dir: tempfile::TempDir,
    repo: std::path::PathBuf,
    corpus_dir: std::path::PathBuf,
    manifest_path: std::path::PathBuf,
}

impl CorpusFixture {
    fn new() -> Self {
        let temp_dir = tempfile::tempdir().unwrap();
        let repo = temp_dir.path().join("repo");
        let corpus_dir = temp_dir.path().join("corpus");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&corpus_dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--quiet", "--object-format=sha1"])
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );

        let mut ids = Vec::new();
        for _ in 0..7 {
            let mut git = Command::new("git");
            git.arg("-C").arg(&repo).args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "--quiet",
                "-m",
                "fixture",
            ]);
            assert!(git.status().unwrap().success());
            let output = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(output.status.success());
            ids.push(String::from_utf8(output.stdout).unwrap().trim().to_owned());
        }
        use predictive_baseline::corpus_history::history_fingerprint;

        let fingerprint = history_fingerprint(&repo, "sha1", &ids[1], &ids[6]).unwrap();
        let names = ["train", "validation", "test"];
        let splits = names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let base = index * 2;
                let first = DATASET.lines().next().unwrap();
                let mut record: Value = serde_json::from_str(first).unwrap();
                record["sample_id"] = serde_json::json!(format!("git-blob-sha1:{name}"));
                let p = &mut record["provenance"];
                p["base_oid"] = serde_json::json!(ids[base]);
                p["tip_oid"] = serde_json::json!(ids[base + 2]);
                p["window_commit_oids"] = serde_json::json!(&ids[base + 1..=base + 2]);
                p["extraction"]["min_commits"] = serde_json::json!(2);
                p["extraction"]["max_commits"] = serde_json::json!(2);
                p["extraction"]["max_paths"] = serde_json::json!(100);
                p["extraction"]["max_record_bytes"] = serde_json::json!(100_000);
                p["extraction"]["rename_detection"] = serde_json::json!(false);
                for i in 0..2 {
                    record["target"]["groups"][i]["source_commit_oids"] =
                        serde_json::json!([ids[base + 1 + i]]);
                }
                let contents = record.to_string();
                let filename = format!("{name}.jsonl");
                let contents = format!("{contents}\n");
                std::fs::write(corpus_dir.join(&filename), &contents).unwrap();
                serde_json::json!({
                    "name": name,
                    "file": filename,
                    "blob_id": format!("git-blob-sha1:{}", git_hash(&repo, contents.as_bytes())),
                    "first_commit_oid": ids[base + 1],
                    "last_commit_oid": ids[base + 2],
                    "commit_count": 2,
                    "candidate_windows": 1,
                    "sample_count": 1,
                    "exclusions": {"invalid": 0}
                })
            })
            .collect::<Vec<_>>();
        let manifest = serde_json::json!({
            "schema": "predictive.corpus-manifest/v1",
            "split_policy": "explicit-temporal-boundaries/v1",
            "history_fingerprint": fingerprint,
            "limits": {
                "max_history_commits": 10,
                "max_split_bytes": 1_000_000
            },
            "oid_algorithm": "sha1",
            "git_version": "test",
            "history": {
                "start_oid": ids[1],
                "end_oid": ids[6],
                "train_end_oid": ids[2],
                "validation_end_oid": ids[4],
                "commit_count": 6
            },
            "extraction": {
                "observation_schema": "change.observation/v1",
                "target_schema": "commit.structure/v1",
                "feature_profile": "structural-v1",
                "low_value_profile": "git-autocommit-default-v2",
                "extractor_version": "test",
                "rename_detection": false,
                "content_bearing_features": false,
                "min_commits": 2,
                "max_commits": 2,
                "max_paths": 100,
                "max_record_bytes": 100_000
            },
            "splits": splits,
            "total_samples": 3
        });
        let manifest_path = corpus_dir.join("manifest.json");
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        Self {
            _temp_dir: temp_dir,
            repo,
            corpus_dir,
            manifest_path,
        }
    }
}

fn git_hash(repo: &std::path::Path, bytes: &[u8]) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

use crate::predictive_baseline::{
    BaselineKind, DatasetRecord, EvaluationReport, Observation, Partition,
    evaluate as evaluate_baseline, evaluate_predictions, partition_from_groups, validate_records,
};
use anyhow::{Context, Result, bail};
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const STATE_SCHEMA: &str = "jev.structural-state/v1";
const MAX_PATHS_PER_SAMPLE: usize = 128;
const MAX_REQUEST_BYTES: usize = 32 * 1024;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_MODEL_NAME_BYTES: usize = 128;
const MAX_TIMEOUT_SECONDS: f64 = 600.0;

const SYSTEM_PROMPT: &str = "\
You are an advisory commit-grouping predictor. Group every supplied path ID \
into exactly one atomic commit group. Use only the structural features given. \
Do not invent or omit path IDs. Do not write commit messages or make approval \
decisions. Return only a JSON object with this shape: \
{\"groups\":[[\"x0000\",\"x0001\"],[\"x0002\"]]}.";

#[derive(Debug, Clone)]
pub struct Config {
    pub prediction_url: String,
    pub model: String,
    pub timeout_seconds: f64,
}

#[derive(Debug, Serialize)]
pub struct AdvisoryReport {
    pub schema: &'static str,
    pub model: String,
    pub sample_count: usize,
    pub total_request_bytes: usize,
    pub total_response_bytes: usize,
    pub latency_ms: Vec<u64>,
    pub scoring: EvaluationReport,
    pub baseline_comparisons: Vec<EvaluationReport>,
}

#[derive(Debug, Serialize)]
struct StructuralState {
    schema: &'static str,
    feature_profile: &'static str,
    paths: Vec<StructuralPath>,
}

#[derive(Debug, Serialize)]
struct StructuralPath {
    id: String,
    status: String,
    file_class: &'static str,
    path_depth: &'static str,
    change_size: &'static str,
    binary: bool,
    low_value: bool,
    parent_group: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupPrediction {
    groups: Vec<Vec<String>>,
}

struct PreparedState {
    state: StructuralState,
    model_to_dataset_id: BTreeMap<String, String>,
}

pub fn evaluate(records: &[DatasetRecord], config: &Config) -> Result<AdvisoryReport> {
    validate_config(config)?;
    validate_records(records)?;
    let endpoint = endpoint_url(&config.prediction_url)?;
    let client = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(Duration::from_secs_f64(config.timeout_seconds))
        .build()
        .context("unable to build local prediction client")?;

    let mut predictions = Vec::with_capacity(records.len());
    let mut latency_ms = Vec::with_capacity(records.len());
    let mut total_request_bytes = 0usize;
    let mut total_response_bytes = 0usize;

    for record in records {
        let (partition, request_bytes, response_bytes, elapsed) =
            request_partition(&client, &endpoint, &config.model, &record.observation)?;
        predictions.push(partition);
        total_request_bytes = total_request_bytes.saturating_add(request_bytes);
        total_response_bytes = total_response_bytes.saturating_add(response_bytes);
        latency_ms.push(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
    }

    let predictor_id = format!("local-structured-model/{}/v1", config.model);
    let scoring = evaluate_predictions(records, &predictions, &predictor_id)?;
    let baseline_comparisons = [
        BaselineKind::SingleGroup,
        BaselineKind::Singleton,
        BaselineKind::ParentDirectory,
    ]
    .into_iter()
    .map(|baseline| evaluate_baseline(records, baseline))
    .collect::<Result<Vec<_>>>()?;

    Ok(AdvisoryReport {
        schema: "predictive.advisory-report/v1",
        model: config.model.clone(),
        sample_count: records.len(),
        total_request_bytes,
        total_response_bytes,
        latency_ms,
        scoring,
        baseline_comparisons,
    })
}

fn validate_config(config: &Config) -> Result<()> {
    let model = config.model.trim();
    if model.is_empty()
        || model.len() > MAX_MODEL_NAME_BYTES
        || model != config.model
        || model.chars().any(char::is_control)
    {
        bail!(
            "model name must be trimmed, non-empty, at most 128 bytes, and contain no control characters"
        );
    }
    if !config.timeout_seconds.is_finite()
        || config.timeout_seconds <= 0.0
        || config.timeout_seconds > MAX_TIMEOUT_SECONDS
    {
        bail!("timeout_seconds must be greater than zero and at most 600");
    }
    Ok(())
}

fn endpoint_url(base_url: &str) -> Result<Url> {
    let mut url = Url::parse(base_url).context("prediction_url must be a valid URL")?;
    if url.scheme() != "http" && url.scheme() != "https" {
        bail!("prediction_url must use HTTP or HTTPS");
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("prediction_url must not contain credentials, query parameters, or a fragment");
    }

    let host = url
        .host_str()
        .context("prediction_url must include a host")?;
    let is_loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    if !is_loopback {
        bail!("the research predictor currently allows loopback endpoints only");
    }

    let base_path = url.path().trim_end_matches('/');
    if !base_path.is_empty() && base_path != "/v1" {
        bail!("prediction_url must be an API root, optionally ending in /v1");
    }
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| anyhow::anyhow!("prediction_url cannot be used as a base URL"))?;
        segments.pop_if_empty();
        segments.push("chat").push("completions");
    }
    Ok(url)
}

fn request_partition(
    client: &Client,
    endpoint: &Url,
    model: &str,
    observation: &Observation,
) -> Result<(Partition, usize, usize, Duration)> {
    if observation.paths.len() > MAX_PATHS_PER_SAMPLE {
        bail!(
            "sample has {} paths; local advisory limit is {}",
            observation.paths.len(),
            MAX_PATHS_PER_SAMPLE
        );
    }

    let prepared = project_observation(observation)?;
    let user_content = serde_json::to_string(&prepared.state)
        .context("unable to serialize structural prediction state")?;
    let request = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": user_content}
        ],
        "temperature": 0,
        "max_tokens": 2048,
        "response_format": {"type": "json_object"}
    });
    let request_body =
        serde_json::to_vec(&request).context("unable to serialize prediction request")?;
    if request_body.len() > MAX_REQUEST_BYTES {
        bail!(
            "prediction request is {} bytes; limit is {}",
            request_body.len(),
            MAX_REQUEST_BYTES
        );
    }

    let started = Instant::now();
    let mut response = client
        .post(endpoint.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(request_body.clone())
        .send()
        .context("local prediction endpoint is unavailable")?;
    if !response.status().is_success() {
        bail!(
            "local prediction endpoint returned HTTP {}",
            response.status()
        );
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        bail!("prediction response exceeds the 65536-byte limit");
    }

    let mut response_body = Vec::new();
    response
        .by_ref()
        .take((MAX_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut response_body)
        .context("unable to read prediction response")?;
    if response_body.len() > MAX_RESPONSE_BYTES {
        bail!("prediction response exceeds the 65536-byte limit");
    }
    let elapsed = started.elapsed();

    let response: Value =
        serde_json::from_slice(&response_body).context("prediction response is not valid JSON")?;
    let choices = response
        .get("choices")
        .and_then(Value::as_array)
        .context("prediction response has no choices array")?;
    if choices.len() != 1 {
        bail!("prediction response must contain exactly one choice");
    }
    let content = choices[0]
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .context("prediction response choice has no text content")?;
    let model_groups: GroupPrediction =
        serde_json::from_str(content).context("model output is not the required JSON grouping")?;
    let dataset_groups = map_groups(&model_groups.groups, &prepared.model_to_dataset_id)?;
    let partition = partition_from_groups(observation, &dataset_groups)?;

    Ok((partition, request_body.len(), response_body.len(), elapsed))
}

fn project_observation(observation: &Observation) -> Result<PreparedState> {
    let mut parent_groups = BTreeMap::<String, String>::new();
    let mut model_to_dataset_id = BTreeMap::new();
    let mut paths = Vec::with_capacity(observation.paths.len());

    for (index, path) in observation.paths.iter().enumerate() {
        let model_id = format!("x{index:04}");
        model_to_dataset_id.insert(model_id.clone(), path.id.clone());

        let parent_group = match path.path.encoding.as_str() {
            "utf8" => {
                let parent = path
                    .path
                    .value
                    .rsplit_once('/')
                    .map_or("", |(parent, _)| parent)
                    .to_owned();
                let group_id = format!("d{:04}", parent_groups.len());
                Some(parent_groups.entry(parent).or_insert(group_id).clone())
            }
            "base64" => None,
            encoding => bail!("unsupported path encoding {encoding:?} in observation"),
        };

        let change_size = match (path.additions, path.deletions) {
            (Some(additions), Some(deletions)) => {
                let lines = additions.saturating_add(deletions);
                match lines {
                    0 => "0",
                    1..=10 => "1-10",
                    11..=50 => "11-50",
                    51..=200 => "51-200",
                    201..=1_000 => "201-1000",
                    _ => "1001+",
                }
            }
            (None, None) if path.binary => "binary",
            _ => bail!(
                "observation path {:?} has inconsistent size metadata",
                path.id
            ),
        };

        paths.push(StructuralPath {
            id: model_id,
            status: path.status.clone(),
            file_class: file_class(path.suffix.as_deref()),
            path_depth: match path.path_depth {
                1 => "1",
                2 => "2",
                3 => "3",
                4 => "4",
                _ => "5+",
            },
            change_size,
            binary: path.binary,
            low_value: path.low_value,
            parent_group,
        });
    }

    Ok(PreparedState {
        state: StructuralState {
            schema: STATE_SCHEMA,
            feature_profile: "structural-v1",
            paths,
        },
        model_to_dataset_id,
    })
}

fn file_class(suffix: Option<&str>) -> &'static str {
    match suffix {
        Some(
            ".rs" | ".go" | ".py" | ".js" | ".jsx" | ".ts" | ".tsx" | ".java" | ".c" | ".h"
            | ".cpp" | ".cs" | ".rb" | ".php" | ".sh",
        ) => "source",
        Some(".md" | ".rst" | ".txt") => "documentation",
        Some(".json" | ".toml" | ".yaml" | ".yml" | ".xml" | ".ini") => "configuration",
        Some(".css" | ".scss" | ".html") => "web",
        Some(".lock") => "lockfile",
        Some(".png" | ".jpg" | ".jpeg" | ".gif" | ".svg" | ".pdf") => "media",
        Some(_) => "other",
        None => "no-suffix",
    }
}

fn map_groups(
    groups: &[Vec<String>],
    model_to_dataset_id: &BTreeMap<String, String>,
) -> Result<Vec<Vec<String>>> {
    let expected: BTreeSet<&str> = model_to_dataset_id.keys().map(String::as_str).collect();
    let mut observed = BTreeSet::new();
    let mut mapped = Vec::with_capacity(groups.len());

    for group in groups {
        if group.is_empty() {
            bail!("model prediction contains an empty group");
        }
        let mut dataset_group = Vec::with_capacity(group.len());
        for id in group {
            if !expected.contains(id.as_str()) {
                bail!("model prediction contains unknown path ID {id:?}");
            }
            if !observed.insert(id.as_str()) {
                bail!("model prediction assigns path ID {id:?} more than once");
            }
            dataset_group.push(
                model_to_dataset_id
                    .get(id)
                    .context("internal error: model path ID mapping disappeared")?
                    .clone(),
            );
        }
        mapped.push(dataset_group);
    }

    if observed != expected {
        bail!("model prediction does not cover every ephemeral path ID exactly once");
    }
    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::predictive_baseline::{
        DatasetRecord, EncodedPath, PathObservation, Target, TargetGroup,
    };
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn observation() -> Observation {
        Observation {
            schema: "change.observation/v1".to_owned(),
            feature_profile: "structural-v1".to_owned(),
            paths: vec![
                PathObservation {
                    id: "p0000".to_owned(),
                    path: EncodedPath {
                        encoding: "utf8".to_owned(),
                        value: "private-name/src/app.rs".to_owned(),
                    },
                    status: "modified".to_owned(),
                    binary: false,
                    additions: Some(12),
                    deletions: Some(3),
                    path_depth: 3,
                    suffix: Some(".rs".to_owned()),
                    low_value: false,
                },
                PathObservation {
                    id: "p0001".to_owned(),
                    path: EncodedPath {
                        encoding: "utf8".to_owned(),
                        value: "private-name/src/tests.rs".to_owned(),
                    },
                    status: "added".to_owned(),
                    binary: false,
                    additions: Some(4),
                    deletions: Some(0),
                    path_depth: 3,
                    suffix: Some(".rs".to_owned()),
                    low_value: false,
                },
            ],
        }
    }

    fn record() -> DatasetRecord {
        DatasetRecord {
            schema: "predictive.dataset-record/v1".to_owned(),
            sample_id: "git-blob-sha1:private-sample-id".to_owned(),
            observation: observation(),
            target: Target {
                schema: "commit.structure/v1".to_owned(),
                groups: vec![TargetGroup {
                    id: "g0000".to_owned(),
                    paths: vec!["p0000".to_owned(), "p0001".to_owned()],
                    source_commit_oids: vec!["private-commit-oid".to_owned()],
                }],
            },
            provenance: json!({
                "extraction": {"low_value_profile": "git-autocommit-default-v2"}
            }),
        }
    }

    #[test]
    fn structural_projection_keeps_topology_but_omits_exact_paths() {
        let prepared = project_observation(&observation()).unwrap();
        let serialized = serde_json::to_string(&prepared.state).unwrap();
        assert!(serialized.contains("\"parent_group\":\"d0000\""));
        assert!(!serialized.contains("private-name"));
        assert!(!serialized.contains("app.rs"));
        assert!(!serialized.contains("p0000"));
        assert!(serialized.contains("\"id\":\"x0000\""));
    }

    #[test]
    fn map_groups_requires_exact_ephemeral_id_coverage() {
        let prepared = project_observation(&observation()).unwrap();
        let mapped = map_groups(
            &[vec!["x0000".to_owned(), "x0001".to_owned()]],
            &prepared.model_to_dataset_id,
        )
        .unwrap();
        let partition = partition_from_groups(&observation(), &mapped).unwrap();
        assert_eq!(partition.group_count(), 1);

        let error = map_groups(
            &[vec!["x0000".to_owned()], vec!["x0000".to_owned()]],
            &prepared.model_to_dataset_id,
        )
        .unwrap_err();
        assert!(error.to_string().contains("more than once"));
    }

    #[test]
    fn endpoint_is_loopback_only_and_appends_chat_route() {
        assert_eq!(
            endpoint_url("http://127.0.0.1:8121/v1").unwrap().as_str(),
            "http://127.0.0.1:8121/v1/chat/completions"
        );
        assert!(
            endpoint_url("http://192.168.1.10:8121/v1")
                .unwrap_err()
                .to_string()
                .contains("loopback")
        );
    }

    #[test]
    fn evaluator_sends_only_sanitized_state_and_scores_valid_groups() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                headers.push_str(&line);
            }
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(str::trim)
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap();
            let mut request_body = vec![0; content_length];
            reader.read_exact(&mut request_body).unwrap();

            let completion = json!({
                "choices": [{
                    "message": {
                        "content": "{\"groups\":[[\"x0000\",\"x0001\"]]}"
                    }
                }]
            });
            let response_body = serde_json::to_vec(&completion).unwrap();
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response_body.len()
            )
            .unwrap();
            stream.write_all(&response_body).unwrap();
            request_body
        });

        let report = evaluate(
            &[record()],
            &Config {
                prediction_url: format!("http://{address}/v1"),
                model: "jevk5-4b".to_owned(),
                timeout_seconds: 5.0,
            },
        )
        .unwrap();
        let request_body = String::from_utf8(server.join().unwrap()).unwrap();
        let request: Value = serde_json::from_str(&request_body).unwrap();
        let user_content = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["role"] == "user")
            .unwrap()["content"]
            .as_str()
            .unwrap();
        let projected_state: Value = serde_json::from_str(user_content).unwrap();
        let projected_json = serde_json::to_string(&projected_state).unwrap();

        assert_eq!(projected_state["schema"], "jev.structural-state/v1");
        assert!(projected_json.contains("\"id\":\"x0000\""));
        assert!(!projected_json.contains("private-name"));
        assert!(!request_body.contains("private-name"));
        assert!(!request_body.contains("private-sample-id"));
        assert!(!request_body.contains("private-commit-oid"));
        assert!(report.scoring.samples[0].exact_partition_match);
        assert_eq!(report.model, "jevk5-4b");
        assert_eq!(report.sample_count, 1);
        assert_eq!(report.latency_ms.len(), 1);
        assert_eq!(report.baseline_comparisons.len(), 3);
    }
}

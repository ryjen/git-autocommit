# Predictive commit-grouping baselines

Status: offline research evaluation only.

Tracking: #88 and #92. Dataset semantics are defined in
[Predictive dataset contract](predictive-dataset.md).

## Purpose

Simple baselines establish whether the historical dataset contains useful,
non-trivial commit-boundary signal before introducing a JEPA-style local latent
model. Jev is evaluated separately as an external structured-decision baseline
under #104, not as a latent architecture.

Every baseline must consume only `change.observation/v1`. Record identity,
historical provenance, and target labels are unavailable to the prediction
function by API design.

## Initial baselines

The first evaluator provides three deterministic baselines.

### `sanity-single-group/v1`

Assign every observed path to one commit.

This measures how much of the evaluation set is already explained by a trivial
"everything belongs together" policy.

### `sanity-singleton/v1`

Assign every observed path to its own commit.

This measures the opposite trivial extreme and is especially important on data
with many naturally independent paths.

### `parent-directory/v1`

Group UTF-8 paths by exact parent directory. Repository-root files are grouped
together. Non-UTF-8 paths remain opaque in `structural-v1` and are assigned
individually rather than deriving topology from their base64 representation.

This heuristic has no fitted parameters and intentionally uses only path
structure. It is not expected to be a strong product policy; it is a stable,
interpretable reference point.

### `nearest-neighbor-transfer/v1`

Nearest-neighbour retrieval uses a separate training JSONL input and rejects
both training/evaluation `sample_id` overlap and historical commit overlap
before scoring. The leakage guard unions `provenance.window_commit_oids` with
target `source_commit_oids`, so editing one audit field cannot hide overlap.
Commit OIDs are read only by the evaluator as a leakage guard; they are never
passed to neighbour selection or partition transfer.

Neighbour distance is intentionally small and interpretable. It compares only
structural observation summaries:

- path-count difference;
- binary and low-value path counts;
- total textual-change bucket;
- status histogram;
- suffix histogram.

Equal-distance candidates are ordered by the same canonical structural
signature and then by deterministic training-input order. Exact path strings,
path IDs, sample IDs, target labels, and provenance do not participate in
neighbour selection.

After selecting a training observation, its target grouping is transferred to
the evaluation observation by assigning each evaluation path to the most similar
source-group prototype. Per-path similarity uses declared observation features:
suffix, UTF-8 parent-directory leaf, status, binary/low-value flags, path depth,
and change-size bucket. The transferred labels are canonicalized before scoring.

This baseline is deliberately simple; it is evidence about how far local
structural retrieval can go before a fitted or latent model is justified.

Any conventional fitted baseline remains separate follow-up work in #92.

## Metrics

For each sample, the evaluator reports:

- pairwise same-group true/false positives and false negatives;
- pairwise precision, recall, and F1;
- Adjusted Rand Index (ARI);
- exact partition match, invariant to arbitrary group labels;
- predicted and target group counts;
- absolute group-count error.

Pairwise counts and ARI are derived from target/predicted contingency counts
rather than enumerating every path pair. Exact partition equivalence uses
bidirectional label mappings. This keeps scoring approximately O(paths log
groups) instead of O(paths²), which matters for large local research corpora.

Pairwise precision or recall is emitted as JSON `null` when its denominator is
zero rather than inventing a numeric score. This matters for singleton-heavy and
single-group-heavy samples.

Aggregate pair counts are micro-aggregated across the evaluation set. ARI,
exact-match rate, and group-count error are summarized across samples.

## Segmentation

Reports include deterministic segments for:

- observed path count: 1, 2–4, 5–8, 9–16, 17+;
- target group count: 1, 2, 3–4, 5+;
- binary-file presence;
- low-value-file presence;
- textual changed lines: 0–20, 21–100, 101–500, 501+.

The intent is to make trivial sample composition visible rather than relying on
one favorable global metric.

## Input boundary

Input is JSON Lines containing `predictive.dataset-record/v1` records.

The evaluator uses a dedicated strict deserialization schema. Unknown fields
inside `change.observation/v1` are rejected. In particular, a sample ID,
historical commit count, OID, target-derived field, or provenance field cannot
silently appear in the predictor observation.

Prediction receives only:

```text
change.observation/v1
        |
        v
    baseline
        |
        v
 predicted partition
```

Scoring receives the target only after prediction:

```text
predicted partition ----+
                        +--> metrics
commit.structure/v1 ----+
```

The record-level `sample_id` is used for duplicate detection and result
attribution only. It is not available to the baseline predictor.

## Running the evaluator

Generate local records using the extractor from #91, concatenate eligible
records into a JSONL file, then run:

```sh
cargo run --example predictive_baseline -- \
  --input ./samples.jsonl \
  --baseline parent-directory \
  --pretty
```

The supported values are:

```text
single-group
singleton
parent-directory
nearest-neighbor
```

Nearest-neighbour additionally requires an explicit disjoint training file:

```sh
cargo run --example predictive_baseline -- \
  --input ./validation.jsonl \
  --train ./train.jsonl \
  --baseline nearest-neighbor \
  --pretty
```

The command prints one `predictive.baseline-report/v1` JSON document. It does
not contact a model endpoint or external service.

For reproducible held-out evaluation, use the corpus manifest produced by
`predictive_corpus` and select the evaluation split explicitly. The evaluator
verifies the manifest and each selected split against Git blob IDs in the
specified repository, checks the declared sample counts and feature profile,
and includes manifest digest, split blob ID, exclusion counts, and per-baseline
elapsed time in a `predictive.baseline-experiment/v1` report:

```sh
cargo run --example predictive_baseline -- \
  --manifest ./corpus/manifest.json \
  --repo . \
  --split test \
  --train-split train \
  --baseline all \
  --pretty
```

`--baseline all` evaluates all three deterministic baselines and
nearest-neighbour transfer on the same held-out records. The training split
must precede the selected validation or test split. A single manifest-bound
baseline can omit `--train-split`; nearest-neighbour and `all` require it.
Manifest mode accepts only split data located beside the manifest, with the
filenames and blob IDs declared there.

## Local-model advisory comparison

The research-only `predictive_advisory` example can compare a loopback
OpenAI-compatible model with historical commit-grouping labels:

```sh
cargo run --example predictive_advisory -- \
  --input ./held-out-samples.jsonl \
  --prediction-url http://127.0.0.1:8121/v1 \
  --model jevk5-4b \
  --pretty
```

The URL may instead come from `GIT_AUTOCOMMIT_PREDICTION_URL`; this setting is
separate from `GIT_AUTOCOMMIT_BASE_URL`, which remains the primary commit
planner endpoint.

Use only a declared held-out split for evaluation. The report includes the
grouping metrics above, side-by-side scores against the three implemented
deterministic baselines, request/response byte totals, and per-sample
latencies. These outputs are diagnostic prototypes, not evidence for runtime
integration; the manifest-bound baseline evaluator provides reproducible
comparison for offline experiments.

The evaluator contacts only a loopback endpoint and sends a bounded
`jev.structural-state/v1` projection. It uses ephemeral path IDs, bounded file
classes and change-size buckets, and anonymized same-parent relationships. It
does not send exact paths, source, diffs, sample IDs, historical targets,
provenance, or commit messages. Predictions are validated as an exact
partition of the supplied paths before scoring. The example is not connected
to normal `git-autocommit`; it cannot influence commits and does not generate
Conventional Commit messages.

## Reproducibility boundary

The initial evaluator intentionally does not choose train/validation/test splits
itself. Split construction belongs to the dataset-manifest work because windows
must be assigned after disjoint historical ranges are established.

For held-out claims:

- evaluate only records from the declared held-out split;
- never tune heuristic/fitted parameters on test data;
- compare baselines on identical eligible sample IDs;
- retain exclusion counts and split-manifest digest with the experiment result;
- report temporal and repository holdouts separately when both exist.

Manifest mode enforces the declared split digest, record count, and feature
profile, and records the split's exclusion counts in the result. Nearest-
neighbour transfer additionally requires an earlier explicit training split
and rejects overlapping sample identities or historical commit windows. A
conventional fitted baseline remains deferred until corpus size and measured
performance justify it. Portable peak-memory measurement is not included;
reports record per-baseline elapsed time only.

## Decision boundary

These reports are research evidence only. They do not influence commit
authorization, deterministic validation, human review, signing, or Git mutation.

A latent model should not proceed toward runtime consideration merely because
it beats a sanity baseline. It must outperform the strongest appropriate simple
baseline on leakage-checked held-out data at a cost appropriate for a CLI tool.


## Feature-profile consistency

Evaluation requires every record in one input set to declare the same
`provenance.extraction.low_value_profile`. The report records that profile
alongside `structural-v1`; mixed or missing profiles fail closed. This prevents
metrics or low-value segmentation from silently combining incompatible
classifier semantics.

Nearest-neighbour additionally requires training and evaluation inputs to use
the same low-value profile; cross-profile retrieval fails closed.


Repository-root paths use a typed root key rather than an in-band string sentinel, so a real directory such as `<root>/` cannot collide with the root group.

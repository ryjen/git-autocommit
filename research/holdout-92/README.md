# Commit grouping holdout for #92

Freeze the two repository-local manifests before scoring. Use the examples
at ryjen/git-autocommit revision `bbb86c235f68e33db81f1906acff2b4456f2c2f4`
with Git 2.56.1, Rust 1.100.1 and the locked debug build. No fitting, random
sampling, test tuning or external prediction service.

| Local manifest | Public history | Role |
| --- | --- | --- |
| git-autocommit.json | ryjen/git-autocommit | Original pilot train only |
| ripgrep.json | BurntSushi/ripgrep | Last 300 first-parent commits through the recorded end, oldest first, divided 180/60/60 |

The primary comparison evaluates single-group, singleton, parent-directory
and nearest-neighbor on every eligible ripgrep test window in file order.
Only nearest-neighbor uses training rows. Keep ripgrep train and validation
out of the transfer comparison. For a secondary within-project comparison,
change only the retrieval pool to ripgrep train. Pool sizes differ.

Use pooled same-group pair F1 as primary, alongside precision, recall, mean
ARI, exact partition rate and mean absolute group-count error. Preserve nulls.
Overlapping windows share commits. Repeat the transfer comparison on eligible
two-commit windows at test positions (1,2), (3,4), through (59,60) without
replacement for exclusions. This checks sensitivity to both overlap and
window length. One repository cannot establish generalization across projects.

## Reproduction

Build `predictive_corpus` and `predictive_baseline` with Cargo using
`--offline --locked` after provisioning dependencies. For each local
manifest, run the following with a full local history and a fresh output
directory. Use the four OIDs from its history object in the order shown.

```sh
predictive_corpus --repo "$repo" --history-start "$start_oid" \
  --train-end "$train_end_oid" --validation-end "$validation_end_oid" \
  --history-end "$end_oid" --output-dir "$out"
cmp "$out/manifest.json" "$manifest"
```

Require each split's Git blob ID to match, all assigned commit ranges and
sample IDs to be disjoint, and window and target OIDs to stay within their
assigned range. Reject missing, reordered or extra predictions. Use the
following with G and R set to the git-autocommit and ripgrep output directories.

```sh
for b in single-group singleton parent-directory; do
  predictive_baseline --input "$R/test.jsonl" --baseline "$b" > "$b.json"
done
predictive_baseline --input "$R/test.jsonl" --train "$G/train.jsonl" \
  --baseline nearest-neighbor > transfer.json
predictive_baseline --repo "$ripgrep_repo" --manifest "$R/manifest.json" \
  --split test --train-split train --baseline all > within.json
```

For the sensitivity check, filter the input in file order by the exact
window_commit_oids pairs above. Keep the original training file unchanged.

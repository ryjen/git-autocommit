use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const REPOSITORY_DOMAIN: &[u8] = b"git-autocommit predictive repository v1";
const TOKEN_ENV: &str = "GIT_AUTOCOMMIT_BEARER_TOKEN";
const TOKEN_FILE_ENV: &str = "GIT_AUTOCOMMIT_BEARER_TOKEN_FILE";

pub(super) fn direct_parent(repo: &Path, commit: &str) -> Result<String> {
    let line = git_text(repo, &["rev-list", "--parents", "-n", "1", commit], None)?;
    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
    if fields.len() < 2 {
        bail!("history_start must have a parent so a staged-like base state exists");
    }
    Ok(fields[1].to_owned())
}

pub(super) fn first_parent_range(
    repo: &Path,
    base: &str,
    tip: &str,
    max_history_commits: usize,
) -> Result<Vec<String>> {
    let range = format!("{base}..{tip}");
    let max_count = format!("--max-count={}", max_history_commits.saturating_add(1));
    let count_text = git_text(
        repo,
        &["rev-list", "--count", &max_count, "--first-parent", &range],
        None,
    )?;
    let bounded_count = count_text
        .parse::<usize>()
        .context("Git returned an invalid bounded first-parent history count")?;
    if bounded_count > max_history_commits {
        bail!(
            "selected history exceeds max_history_commits {}",
            max_history_commits
        );
    }

    let output = git_text(
        repo,
        &["rev-list", "--first-parent", "--reverse", &range],
        None,
    )?;
    let commits: Vec<String> = output
        .lines()
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if commits.is_empty() {
        bail!("selected history range is empty");
    }
    if commits.len() != bounded_count {
        bail!("selected history changed while corpus boundaries were being resolved");
    }

    let mut expected_parent = base.to_owned();
    for commit in &commits {
        let line = git_text(repo, &["rev-list", "--parents", "-n", "1", commit], None)?;
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.is_empty() || fields[0] != commit.as_str() {
            bail!("Git returned unexpected commit identity while validating history");
        }
        if fields.len() < 2 || fields[1] != expected_parent {
            bail!("selected commits do not form a contiguous first-parent history");
        }
        expected_parent.clone_from(commit);
    }
    Ok(commits)
}

pub(crate) fn history_fingerprint(
    repo: &Path,
    oid_algorithm: &str,
    history_start: &str,
    history_end: &str,
) -> Result<String> {
    let mut preimage = Vec::new();
    push_field(&mut preimage, REPOSITORY_DOMAIN);
    push_field(&mut preimage, oid_algorithm.as_bytes());
    push_field(&mut preimage, history_start.as_bytes());
    push_field(&mut preimage, history_end.as_bytes());
    let digest = git_text(repo, &["hash-object", "--stdin"], Some(&preimage))?;
    Ok(format!("git-blob-{oid_algorithm}:{digest}"))
}

fn push_field(buffer: &mut Vec<u8>, field: &[u8]) {
    buffer.extend_from_slice(&(field.len() as u64).to_be_bytes());
    buffer.extend_from_slice(field);
}

pub(super) fn git_text(repo: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String> {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }

    let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
    command
        .arg("-C")
        .arg(repo)
        .arg("--no-replace-objects")
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove(TOKEN_ENV)
        .env_remove(TOKEN_FILE_ENV)
        .env_remove("GIT_EXTERNAL_DIFF")
        .env_remove("GIT_DIFF_OPTS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin.is_some() {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }

    let mut child = command.spawn().context("unable to execute Git")?;
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .context("unable to open Git stdin")?
            .write_all(input)
            .context("unable to write Git stdin")?;
    }
    let output = child.wait_with_output().context("unable to wait for Git")?;
    if !output.status.success() {
        let stderr = &output.stderr[..output.stderr.len().min(4_096)];
        bail!(
            "Git command failed ({}): {}",
            args.join(" "),
            String::from_utf8_lossy(stderr).trim()
        );
    }
    String::from_utf8(output.stdout)
        .context("Git returned non-UTF-8 metadata")
        .map(|value| value.trim().to_owned())
}

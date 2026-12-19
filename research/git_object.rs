use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn hash_object(repo: &Path, bytes: &[u8]) -> Result<String> {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }

    let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut child = command
        .arg("-C")
        .arg(repo)
        .arg("--no-replace-objects")
        .args(["hash-object", "--stdin"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .context("unable to execute Git hash-object")?;

    child
        .stdin
        .take()
        .context("unable to open Git stdin")?
        .write_all(bytes)
        .context("unable to write Git hash-object input")?;

    let output = child
        .wait_with_output()
        .context("unable to wait for Git hash-object")?;
    if !output.status.success() {
        let stderr = &output.stderr[..output.stderr.len().min(4_096)];
        bail!(
            "Git hash-object failed: {}",
            String::from_utf8_lossy(stderr).trim()
        );
    }

    let object_id = String::from_utf8(output.stdout)
        .context("Git returned a non-UTF-8 object ID")?
        .trim()
        .to_owned();
    if object_id.is_empty() || !object_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("Git returned an invalid object ID");
    }
    Ok(object_id)
}

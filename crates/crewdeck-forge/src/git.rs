use std::path::Path;

use crate::{Error, Result, process};
use process::argv;

pub(crate) async fn ensure_origin(dir: &Path) -> Result<()> {
    let output = process::execute(
        "git",
        dir,
        &argv!["remote", "get-url", "origin"],
        None,
        false,
    )
    .await
    .map_err(|source| Error::Process {
        command: "git remote get-url origin".to_owned(),
        source,
    })?;
    if output.status.success() {
        Ok(())
    } else {
        Err(Error::NoRemote {
            remote: "origin".to_owned(),
            stderr: output.stderr,
        })
    }
}

pub(crate) async fn push_branch(dir: &Path, branch: &str) -> Result<()> {
    let args = argv!["push", "--set-upstream", "origin", branch.to_owned()];
    let output = process::execute("git", dir, &args, None, false)
        .await
        .map_err(|source| Error::Process {
            command: "git push".to_owned(),
            source,
        })?;
    if output.status.success() {
        return Ok(());
    }
    let lower = output.stderr.to_ascii_lowercase();
    if lower.contains("rejected") || lower.contains("failed to push some refs") {
        Err(Error::PushRejected {
            stderr: output.stderr,
        })
    } else {
        Err(Error::Git {
            command: output.command,
            status: output.status.to_string(),
            stderr: output.stderr,
        })
    }
}

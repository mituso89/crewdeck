use crewdeck_git::Git;

use crate::{Error, Result};

pub(crate) async fn ensure_origin(git: &Git) -> Result<()> {
    git.require_origin().await.map_err(|error| match error {
        crewdeck_git::Error::Git { stderr, .. } => Error::NoRemote {
            remote: "origin".to_owned(),
            stderr,
        },
        error => Error::Worktree(error),
    })
}

pub(crate) async fn push_branch(git: &Git, branch: &str) -> Result<()> {
    git.push_branch(branch).await.map_err(|error| match error {
        crewdeck_git::Error::Git { stderr, .. } if is_rejected(&stderr) => {
            Error::PushRejected { stderr }
        }
        crewdeck_git::Error::Git {
            command,
            status,
            stderr,
        } => Error::Git {
            command,
            status,
            stderr,
        },
        error => Error::Worktree(error),
    })
}

fn is_rejected(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("rejected") || lower.contains("failed to push some refs")
}

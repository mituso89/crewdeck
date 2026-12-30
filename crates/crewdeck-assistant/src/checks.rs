use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{CODE_HOST_TOKEN_ENV, resolve_command};
use crewdeck_git::Git;
use crewdeck_process::{Ended, KeptOutput, Limits, run_in_one_output};
use crewdeck_store::{Store, WaitingCheck};
use crewdeck_types::{AGENT_SESSION_VAR, CheckCommand, CheckResult};
use tokio::process::Command;
use tokio::sync::watch;

use crate::backend::read_store;
use crate::on_heap;
use crate::seat::{Stop, stop_requested};

const KEPT_OUTPUT_BYTES: usize = 16 * 1024;
const RETRY_DELAY: Duration = Duration::from_secs(5);
const OTHER_HOST_TOKEN_ENV: [&str; 3] =
    ["CI_JOB_TOKEN", "AZURE_DEVOPS_EXT_PAT", "SYSTEM_ACCESSTOKEN"];

pub(crate) async fn run_waiting_checks(
    store: Arc<Store>,
    worktrees_dir: PathBuf,
    mut stop: watch::Receiver<Stop>,
) {
    let mut changes = store.subscribe_changes();
    loop {
        let round = async {
            changes.borrow_and_update();
            let next = match read_store(&store, |reader| reader.next_waiting_check()).await {
                Ok(next) => next,
                Err(error) => {
                    tracing::warn!(?error, "the next required check could not be read");
                    tokio::time::sleep(RETRY_DELAY).await;
                    return;
                }
            };
            let Some(check) = next else {
                let _ = changes.changed().await;
                return;
            };
            if let Err(error) = on_heap(|| run_check(&store, &worktrees_dir, &check)).await {
                tracing::warn!(%error, "the result of a required check could not be saved");
                tokio::time::sleep(RETRY_DELAY).await;
            }
        };
        tokio::select! {
            biased;
            () = stop_requested(&mut stop) => return,
            () = round => {}
        }
    }
}

async fn run_check(
    store: &Arc<Store>,
    worktrees_dir: &Path,
    check: &WaitingCheck,
) -> crewdeck_store::Result<()> {
    if !store.writer().begin_check_run(check.id).await? {
        return Ok(());
    }
    let git = Git::new(&check.repo_path, worktrees_dir);
    let (result, output) = tokio::select! {
        () = no_longer_wanted(store, check) => return Ok(()),
        ended = on_heap(|| run_in_check_folder(&git, check)) => {
            ended.unwrap_or_else(|reason| (CheckResult::NotStarted, reason))
        }
    };
    store.writer().end_check_run(check.id, result, output).await
}

async fn no_longer_wanted(store: &Arc<Store>, check: &WaitingCheck) {
    let mut changes = store.subscribe_changes();
    let id = check.id;
    loop {
        if let Ok(false) = read_store(store, move |reader| reader.is_waiting_check(id)).await {
            return;
        }
        if changes.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

async fn run_in_check_folder(
    git: &Git,
    check: &WaitingCheck,
) -> Result<(CheckResult, String), String> {
    let folder = git
        .open_check_folder(check.change.project_id, &check.change.head)
        .await
        .map_err(|error| {
            format!(
                "crewdeck could not put the commit in the check folder: {}",
                crewdeck_crew::error_chain(&error)
            )
        })?;
    let command = command_in(folder.path(), &check.command).await?;
    let limits = Limits {
        time: check.time_limit,
        output_bytes: KEPT_OUTPUT_BYTES,
    };
    let (ended, output) = run_in_one_output(command, limits)
        .await
        .map_err(|error| format!("`{}` could not start: {error}", check.command.program()))?;
    let result = match ended {
        Ended::TimedOut => CheckResult::TimedOut,
        Ended::Exited(status) if status.success() => CheckResult::Passed,
        Ended::Exited(_) => CheckResult::Failed,
    };
    Ok((result, readable(&output)))
}

async fn command_in(folder: &Path, check: &CheckCommand) -> Result<Command, String> {
    let named = Path::new(check.program());
    let wanted = if named.components().count() > 1 {
        folder.join(named)
    } else {
        named.to_path_buf()
    };
    let found = resolve_command(&wanted).await.map_err(|_missing| {
        format!(
            "The program `{}` was not found. crewdeck looks for it in PATH, and a program written with a folder, like `./scripts/check`, in the checked commit, where it must be allowed to run.",
            check.program()
        )
    })?;
    let mut command = Command::new(found.program);
    command
        .args(check.args())
        .current_dir(folder)
        .env("PATH", found.path_env)
        .env(AGENT_SESSION_VAR, "1");
    for token in CODE_HOST_TOKEN_ENV.into_iter().chain(OTHER_HOST_TOKEN_ENV) {
        command.env_remove(token);
    }
    Ok(command)
}

fn readable(output: &KeptOutput) -> String {
    let text = output.text();
    let text = if output.cut {
        text.split_once('\n')
            .map_or(text.as_str(), |(_, rest)| rest)
    } else {
        &text
    };
    let plain = without_escapes(text);
    plain
        .split('\n')
        .map(|line| {
            let line = line.trim_end();
            line.rsplit('\r').next().unwrap_or(line)
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_owned()
}

fn without_escapes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|ch| !('@'..='~').contains(&ch)) {},
                Some(']') => {
                    while chars
                        .next()
                        .is_some_and(|ch| ch != '\u{7}' && ch != '\u{1b}')
                    {}
                    chars.next_if_eq(&'\\');
                }
                _ => {}
            },
            '\n' | '\r' | '\t' => plain.push(ch),
            ch if ch.is_control() => {}
            ch => plain.push(ch),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use crewdeck_process::KeptOutput;
    use crewdeck_types::AGENT_SESSION_VAR;

    use super::{command_in, readable};

    fn shown(text: &str, cut: bool) -> String {
        readable(&KeptOutput {
            bytes: text.as_bytes().to_vec(),
            cut,
        })
    }

    #[tokio::test]
    async fn a_check_runs_in_its_folder_without_code_host_tokens_and_with_the_agent_marker() {
        let dir = tempfile::tempdir().unwrap();
        let check = "git status --short".parse().unwrap();
        let command = command_in(dir.path(), &check).await.unwrap();
        let command = command.as_std();
        assert_eq!(command.get_current_dir(), Some(dir.path()));
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["status", "--short"]
        );
        let set_to = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == OsStr::new(name))
                .map(|(_, value)| value)
        };
        for token in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GITLAB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "OAUTH_TOKEN",
            "CI_JOB_TOKEN",
            "AZURE_DEVOPS_EXT_PAT",
            "SYSTEM_ACCESSTOKEN",
        ] {
            assert_eq!(set_to(token), Some(None), "{token}");
        }
        assert_eq!(set_to(AGENT_SESSION_VAR), Some(Some(OsStr::new("1"))));
    }

    #[test]
    fn colours_links_and_progress_lines_become_plain_text() {
        assert_eq!(
            shown(
                "\u{1b}[31mred\u{1b}[0m\r\n10%\r100%\n\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{1b}\\\tend\n\n",
                false
            ),
            "red\n100%\nlink\tend"
        );
    }

    #[test]
    fn a_cut_output_starts_at_a_whole_line() {
        assert_eq!(shown("alf a line\nwhole\n", true), "whole");
        assert_eq!(shown("one long line", true), "one long line");
    }
}

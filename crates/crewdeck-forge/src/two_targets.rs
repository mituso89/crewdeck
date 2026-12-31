use crewdeck_git::{Git, SecondCommit, SecondCommitMade};
use crewdeck_store::OpenedPullRequest;
use crewdeck_types::TaskId;

use crate::{
    Error, Forge, PullRequest, PullRequestState, READ_ATTEMPTS, Result, ensure_task_is_here,
    host::NewPullRequest, host::TemplatePlace, lock_departure, text,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FirstPullRequest {
    pub draft: bool,
    pub label: Option<String>,
    pub assignee: Option<String>,
}

impl Forge {
    #[must_use]
    pub fn on_second_target(&self) -> Self {
        Self {
            on_second_target: true,
            ..self.clone()
        }
    }

    pub async fn open_second_pr(
        &self,
        task_id: TaskId,
        target: &str,
        task_head: &str,
        commit: &SecondCommit,
    ) -> Result<PullRequest> {
        let _departing = lock_departure(task_id).await;
        let state = self.state(task_id).await?;
        ensure_task_is_here(&state)?;
        let first = state.record()?;
        let git = self.git(&state.project);
        let (host, repo) = self.host_of_origin(&git).await?;
        let dir = git.repo();
        let task_branch = Git::branch_name(task_id);
        let on_own_branch = commit.made != SecondCommitMade::TaskBranch;
        let branch = if on_own_branch {
            git.push_second_branch(task_id, &commit.head)
                .await
                .map_err(|error| Error::from_origin_on(error, host.words()))?;
            Git::second_branch_name(task_id)
        } else if first.head == commit.head {
            task_branch.clone()
        } else {
            return Err(Error::Worktree(crewdeck_git::Error::HeadMoved {
                expected: commit.head.clone(),
                actual: first.head,
            }));
        };
        let new = NewPullRequest {
            base: target,
            branch: &branch,
            title: &text::pull_request_title(&state.task.title),
            body: &text::second_pull_request_body(
                host.words().request,
                &state.project.task_key(state.task.number),
                &first.url,
                target,
            ),
            draft: false,
            label: None,
            assignee: None,
        };
        let url = match host.find(dir, &repo, &branch, Some(target)).await? {
            Some(url) => url,
            None => self.create(host, dir, &repo, new, Some(target)).await?,
        };
        if url == first.url {
            return Err(Error::SameTarget {
                request: host.words().request,
                target: target.to_owned(),
            });
        }
        let status = self.view_at(dir, &url, &commit.head).await?;
        if on_own_branch
            && let Some(replaced) = host.find(dir, &repo, &task_branch, Some(target)).await?
            && replaced != first.url
        {
            host.close(dir, &replaced).await?;
        }
        self.on_second_target()
            .writer()
            .record_task_pull_request_opened(
                task_id,
                OpenedPullRequest {
                    target: target.to_owned(),
                    branch,
                    head: commit.head.clone(),
                    task_head: task_head.to_owned(),
                    draft: false,
                    url: status.url.clone(),
                    number: status.number,
                },
            )
            .await?;
        Ok(status)
    }

    pub async fn mark_first_pr_ready(&self, task_id: TaskId) -> Result<PullRequest> {
        let state = self.state(task_id).await?;
        ensure_task_is_here(&state)?;
        let first = state.record()?;
        let git = self.git(&state.project);
        let (host, dir) = (self.host_of(&first.url), git.repo());
        let mut status = host.read(dir, &first.url).await?;
        if status.state == PullRequestState::Open && status.readiness.draft {
            host.mark_ready(dir, &first.url).await?;
            for attempt in 0..READ_ATTEMPTS {
                if attempt > 0 {
                    tokio::time::sleep(self.read_delay).await;
                }
                status = host.read(dir, &first.url).await?;
                if !status.readiness.draft {
                    break;
                }
            }
        }
        if !status.readiness.draft {
            self.store
                .writer()
                .record_pull_request_ready(task_id, first.url)
                .await?;
        }
        Ok(status)
    }

    pub(crate) async fn template(
        &self,
        git: &Git,
        base: &str,
        place: TemplatePlace,
    ) -> Option<String> {
        let read = async {
            let commit = git.target_from_origin(base).await?;
            git.first_text_file(&commit, place.paths, place.most_bytes)
                .await
        };
        match read.await {
            Ok(template) => template.filter(|text| !text.trim().is_empty()),
            Err(error) => {
                tracing::warn!(%error, "the repository's pull request template could not be read");
                None
            }
        }
    }
}

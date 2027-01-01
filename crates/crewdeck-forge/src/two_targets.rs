use crewdeck_git::{Delivered, Git, SecondCommit, SecondCommitMade};
use crewdeck_store::OpenedPullRequest;
use crewdeck_types::{
    TESTER_CONFIRMED_OPTION, TaskId, TaskPullRequestState, WITHOUT_TESTER_OPTION,
    second_target_events, untested_cards,
};

use crate::{
    Error, Forge, PullRequest, PullRequestRecord, PullRequestState, READ_ATTEMPTS, Result,
    TaskState, card, ensure_task_is_here, host::NewPullRequest, host::TemplatePlace,
    lock_departure, text,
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
        if first.head != task_head {
            return Err(Error::Worktree(crewdeck_git::Error::HeadMoved {
                expected: task_head.to_owned(),
                actual: first.head,
            }));
        }
        let git = self.git(&state.project);
        let (host, repo) = self.host_of_origin(&git).await?;
        let dir = git.repo();
        let task_branch = Git::branch_name(task_id);
        let on_own_branch = commit.made != SecondCommitMade::TaskBranch;
        self.store.before_leaving().await?;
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
        let latest = card::latest_pull_request(&second_target_events(&state.events));
        let is_recorded = latest.is_some_and(|latest| latest.url == status.url)
            && self
                .read_store(move |reader| reader.task_pull_requests(task_id))
                .await?
                .iter()
                .any(|request| {
                    request.state == TaskPullRequestState::Open
                        && request.url.as_ref() == Some(&status.url)
                        && request.target == target
                        && request.branch == branch
                        && request.head == commit.head
                        && request.task_head == task_head
                });
        if is_recorded {
            return Ok(status);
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

    pub async fn refused_second_commit(&self, task_id: TaskId) -> Result<Option<String>> {
        let state = self.on_second_target().state(task_id).await?;
        let Some(record) = &state.record else {
            return Ok(None);
        };
        let status = self
            .host_of(&record.url)
            .read(self.git(&state.project).repo(), &record.url)
            .await?;
        Ok((status.head == record.head && status.refusal().is_some()).then_some(status.head))
    }

    pub(crate) async fn stands_on_target(
        &self,
        state: &TaskState,
        record: &PullRequestRecord,
        status: &PullRequest,
    ) -> Option<bool> {
        if !self.on_second_target || status.head != record.head || status.refusal().is_none() {
            return None;
        }
        match self
            .git(&state.project)
            .stands_on_target(&status.base, &status.head)
            .await
        {
            Ok(stands) => Some(stands),
            Err(error) => {
                tracing::warn!(%error, task_id = %state.task.id, "the newest commit of the second target could not be read");
                None
            }
        }
    }

    pub async fn mark_first_pr_ready(&self, task_id: TaskId) -> Result<PullRequest> {
        let state = self.state(task_id).await?;
        ensure_task_is_here(&state)?;
        let first = state.record()?;
        let git = self.git(&state.project);
        let (host, dir) = (self.host_of(&first.url), git.repo());
        let mut status = host.read(dir, &first.url).await?;
        if status.state == PullRequestState::Open && status.readiness.draft {
            self.store.before_leaving().await?;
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

    pub(crate) async fn untested(&self, state: &TaskState, head: &str) -> Option<String> {
        if self.on_second_target {
            return None;
        }
        match self.waits_for_tester(state, head).await {
            Ok(None) => None,
            Ok(Some(target)) => Some(format!(
                "the tester has not confirmed this work in {target} yet"
            )),
            Err(error) => Some(format!(
                "crewdeck could not read whether the tester confirmed this work: {error}"
            )),
        }
    }

    async fn waits_for_tester(&self, state: &TaskState, head: &str) -> Result<Option<String>> {
        let (task_id, project_id) = (state.task.id, state.project.id);
        let (wanted, requests) = self
            .read_store(move |reader| {
                Ok((
                    reader.second_target(project_id)?,
                    reader.task_pull_requests(task_id)?,
                ))
            })
            .await?;
        let Some(target) = wanted.map(|wanted| wanted.branch) else {
            return Ok(None);
        };
        let asked = untested_cards(&state.events, &state.cards)
            .filter(|asked| asked.target == target)
            .collect::<Vec<_>>();
        if let Some(asked) = asked.iter().find(|asked| asked.head == head)
            && card::decision_answer(asked.card) == Some(WITHOUT_TESTER_OPTION)
        {
            return Ok(None);
        }
        let first_url = state.record.as_ref().map(|record| record.url.as_str());
        let (first, others): (Vec<_>, Vec<_>) = requests
            .iter()
            .partition(|request| request.url.as_deref() == first_url);
        let sent = others
            .into_iter()
            .filter(|request| request.target == target)
            .collect::<Vec<_>>();
        if sent.is_empty() && asked.is_empty() {
            return Ok(None);
        }
        let delivered = sent
            .into_iter()
            .rev()
            .find(|request| request.state == TaskPullRequestState::Merged);
        if let Some(delivered) = delivered {
            let confirmed = state.cards.iter().any(|card| {
                Some(card.id) == delivered.tester_card_id
                    && card::decision_answer(card) == Some(TESTER_CONFIRMED_OPTION)
            });
            if !confirmed {
                return Ok(Some(target));
            }
            if delivered.task_head == head {
                return Ok(None);
            }
        }
        let Some(first) = first.first() else {
            return Ok(Some(target));
        };
        let has_new_work = self
            .git(&state.project)
            .has_new_work_for_second(&crewdeck_git::SecondTarget {
                task_id,
                first: &first.target,
                second: &target,
                head,
                delivered: delivered.map(|request| Delivered {
                    task_head: &request.task_head,
                    commit: &request.head,
                    tester_confirmed: true,
                }),
                on_own_branch: true,
                refused: None,
                message: &state.task.title,
            })
            .await
            .map_err(|error| Error::from_origin_on(error, state.words))?;
        Ok(has_new_work.then_some(target))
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

use std::path::PathBuf;

use crewdeck_git::Git;
use crewdeck_types::{Card, CardId, CommitIntoTarget, Project, TaskEvent, TaskId};

use crate::host::BranchRule;
use crate::pr::MergeAnswer;
use crate::{
    Error, Forge, HostWords, MERGE_OPTION_ID, MergeOutcome, PullRequestState, READ_ATTEMPTS,
    READ_ATTEMPTS_AFTER_A_MERGE, Result, TaskState, card,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedMerge {
    pub card_id: CardId,
    pub url: String,
    pub number: u64,
    pub head: String,
    pub base: String,
    pub answered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JointMerge {
    pub change: CommitIntoTarget,
    pub merged: usize,
    pub total: usize,
}

impl JointMerge {
    pub(crate) fn read_attempts(&self) -> u32 {
        if self.merged == 0 {
            READ_ATTEMPTS
        } else {
            READ_ATTEMPTS_AFTER_A_MERGE
        }
    }

    fn target_so_far(&self) -> String {
        format!("{}~{}", self.change.head, self.total - self.merged)
    }
}

#[must_use]
pub fn offered_merge(events: &[TaskEvent], cards: &[Card]) -> Option<OfferedMerge> {
    let record = card::latest_pull_request(events)?;
    let (card_id, shown) = card::latest_merge_card(events)?;
    let card = cards.iter().find(|card| card.id == card_id)?;
    let answered = card::decision_answer(card) == Some(MERGE_OPTION_ID);
    let stands = card::is_open(card) && card.offers(MERGE_OPTION_ID)
        || answered && card::refusal_reason(events, card_id).is_none();
    stands.then_some(OfferedMerge {
        card_id,
        url: shown.url,
        number: record.number,
        head: shown.head,
        base: shown.base?,
        answered,
    })
}

impl Forge {
    pub async fn keeps_apart(
        &self,
        project: &Project,
        offers: &[OfferedMerge],
        target: &str,
    ) -> Result<Option<String>> {
        let Some(first) = offers.first() else {
            return Ok(None);
        };
        let dir = PathBuf::from(&project.repo_path);
        let code_host = self.host_of(&first.url);
        let mut rule = code_host.branch_rule(&dir, &first.url).await?;
        if code_host.reports_behind() && matches!(rule, BranchRule::Hidden | BranchRule::Unknown) {
            let git = self.git(project);
            for offer in offers {
                if git.builds_on(&offer.head, target).await? {
                    continue;
                }
                rule = match self.settled_status(&dir, &offer.url, READ_ATTEMPTS).await? {
                    status if status.state != PullRequestState::Open => continue,
                    status => match status.readiness.answer {
                        MergeAnswer::Ready => BranchRule::MayBeBehind,
                        MergeAnswer::Behind => BranchRule::MustBeCurrent,
                        _ => continue,
                    },
                };
                break;
            }
        }
        let HostWords { host, request, .. } = code_host.words();
        let base = &first.base;
        Ok(match rule {
            BranchRule::MayBeBehind => None,
            BranchRule::MustBeCurrent => Some(format!(
                "The repository on {host} merges a {request} into {base} only when its branch is up to date with {base}. Each merge makes the other branches out of date, so crewdeck cannot merge several {request}s one after another."
            )),
            BranchRule::Hidden => Some(format!(
                "{host} does not show your account whether a branch must be up to date with {base} before it merges. If it must, each merge would block the next one, so crewdeck does not merge several {request}s one after another here."
            )),
            BranchRule::Unknown => Some(format!(
                "crewdeck does not know whether {host} merges a {request} into {base} when its branch is not up to date with {base}. If it does not, each merge would block the next one, so crewdeck does not merge several {request}s one after another here."
            )),
        })
    }

    pub async fn joint_merge_problem(
        &self,
        card_id: CardId,
        joint: &JointMerge,
    ) -> Result<Option<String>> {
        let (card, record) = self.answered_card(card_id).await?;
        let state = self.state(card.task_id).await?;
        let dir = PathBuf::from(&state.project.repo_path);
        let status = match self
            .settled_status(&dir, &record.url, joint.read_attempts())
            .await
        {
            Ok(status) => status,
            Err(error) => return Ok(Some(card::sentence(&error))),
        };
        self.press_problem(&state, &record, &status, Some(joint))
            .await
    }

    pub async fn merge_jointly(&self, card_id: CardId, joint: &JointMerge) -> Result<MergeOutcome> {
        let (card, record) = self.answered_card(card_id).await?;
        if card::decision_answer(&card) != Some(MERGE_OPTION_ID) {
            return Err(Error::MergeCardUnanswered(card_id));
        }
        self.merge(&card, &record, Some(joint)).await
    }

    pub async fn take_back_merge(
        &self,
        task_id: TaskId,
        reason: &str,
    ) -> Result<Option<MergeOutcome>> {
        let state = self.state(task_id).await?;
        if card::open_merge_card(&state.events, &state.cards).is_some() {
            return Ok(None);
        }
        let reason = reason.to_owned();
        let Some(answered) = card::answer_in_progress(&state.events, &state.cards) else {
            return self
                .repost(task_id, MergeOutcome::Refused { reason })
                .await
                .map(Some);
        };
        if card::decision_answer(&answered) != Some(MERGE_OPTION_ID) {
            return Ok(None);
        }
        let (card, record) = self.answered_card(answered.id).await?;
        self.refuse(&card, &record, None, reason).await.map(Some)
    }

    pub async fn target_has_files_of(
        &self,
        project: &Project,
        base: &str,
        expected: &str,
        words: HostWords,
    ) -> Result<bool> {
        let git = self.git(project);
        for attempt in 0..READ_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(self.read_delay).await;
            }
            let target = git
                .target_from_origin(base)
                .await
                .map_err(|error| Error::from_origin_on(error, words))?;
            if git.has_same_files(&target, expected).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) async fn joint_problem(
        &self,
        state: &TaskState,
        joint: &JointMerge,
    ) -> Result<Option<String>> {
        let change = joint.change.clone();
        let checks = self
            .read_store(move |reader| reader.required_checks(&change))
            .await?;
        let CommitIntoTarget {
            base,
            base_head,
            head,
            ..
        } = &joint.change;
        if let Some(reason) = checks.hold_back_reason(head) {
            return Ok(Some(format!(
                "Nothing was merged. For the combined commit, {reason}."
            )));
        }
        let host = state.words.host;
        if joint.merged == 0 {
            let git: Git = self.git(&state.project);
            return Ok(match git.target_on_origin(base).await {
                Ok(target) if target == *base_head => None,
                Ok(_) => Some(format!(
                    "Nothing was merged. {base} on {host} moved after the card was shown."
                )),
                Err(error) => Some(format!(
                    "Nothing was merged. {}",
                    card::sentence(&Error::from_origin_on(error, state.words))
                )),
            });
        }
        if checks.0.is_empty() {
            return Ok(None);
        }
        let holds = self
            .target_has_files_of(&state.project, base, &joint.target_so_far(), state.words)
            .await;
        Ok(match holds {
            Ok(true) => None,
            Ok(false) => Some(format!(
                "Nothing was merged. {base} on {host} has other changes than the ones crewdeck just merged, so the required checks of the combined commit no longer count."
            )),
            Err(error) => Some(format!("Nothing was merged. {}", card::sentence(&error))),
        })
    }
}

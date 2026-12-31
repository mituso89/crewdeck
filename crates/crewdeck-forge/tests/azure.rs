#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

#[path = "support/azure.rs"]
mod azure;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use azure::{FakeAzure, OnComplete, TOKEN};
use crewdeck_forge::{
    CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID, EndingKind, Error, FirstPullRequest, Forge,
    HostWords, MERGE_OPTION_ID, MergeCardOutcome, MergeOutcome, PullRequest, check_code_host_token,
    offered_merge,
};
use crewdeck_git::{Git, SecondCommit, SecondCommitMade};
use crewdeck_store::Store;
use crewdeck_types::{
    Card, CardShape, CareLevel, CodeHostKind, KeyRefusal, Keys, SecretText, TaskId,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const REVIEWERS: &str = "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd";
const STRATEGY: &str = "fa4e907d-c16b-4a4c-9dfa-4916e5d171ab";
const BUILD: &str = "0609b952-1397-4640-95ec-e00a01b2c241";

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command.current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Fixture {
    _temp: TempDir,
    remote: PathBuf,
    worktree: PathBuf,
    store: Arc<Store>,
    azure: FakeAzure,
    forge: Forge,
    task: TaskId,
    head: String,
}

impl Fixture {
    async fn unconnected() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let remote = temp.path().join("remote.git");
        let worktrees = temp.path().join("worktrees");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "crewdeck test"]);
        git(&repo, &["config", "user.email", "crewdeck@example.test"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        let azure = FakeAzure::start(remote.clone()).await;
        let origin = azure.origin();
        git(&repo, &["remote", "add", "origin", &origin]);
        let instead = format!("url.{}.insteadOf", remote.display());
        git(&repo, &["config", &instead, &origin]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);

        let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let project = writer
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        writer
            .set_project_care(project.id, CareLevel::Quick)
            .await
            .unwrap();
        let task = writer
            .create_task(project.id, "Fix the bug", "task brief")
            .await
            .unwrap()
            .id;
        let worktree = Git::new(repo, worktrees.clone())
            .create_worktree(task, "main")
            .await
            .unwrap()
            .path;
        git(&worktree, &["commit", "-q", "--allow-empty", "-m", "work"]);
        fs::write(worktree.join("feature.txt"), "feature\n").unwrap();
        git(&worktree, &["add", "feature.txt"]);
        git(&worktree, &["commit", "-q", "-m", "feature"]);
        let head = git(&worktree, &["rev-parse", "HEAD"]);
        let forge = Forge::new(Arc::clone(&store), worktrees)
            .with_gh_search_path("")
            .with_read_delay(Duration::from_millis(1));
        Self {
            _temp: temp,
            remote,
            worktree,
            store,
            azure,
            forge,
            task,
            head,
        }
    }

    async fn connected() -> Self {
        let mut fixture = Self::unconnected().await;
        let keys = fixture.azure.connect(&fixture.store).await;
        fixture.forge = fixture.forge.with_keys(keys);
        fixture
    }

    async fn opened() -> Self {
        let fixture = Self::connected().await;
        fixture.open().await.unwrap();
        fixture.azure.lock().commit_statuses = vec![status(1, "ci", "succeeded")];
        fixture
    }

    async fn open(&self) -> Result<PullRequest, Error> {
        self.forge.open_pr(self.task, &self.head).await
    }

    async fn status(&self) -> PullRequest {
        self.open().await.unwrap()
    }

    async fn card(&self) -> Card {
        match self.forge.merge_card(self.task, None).await.unwrap() {
            MergeCardOutcome::Waiting { card, .. } => card,
            outcome => panic!("expected a waiting card, got {outcome:?}"),
        }
    }

    async fn press_merge(&self) -> MergeOutcome {
        let card = self.card().await;
        self.press(&card).await
    }

    async fn press(&self, card: &Card) -> MergeOutcome {
        assert_eq!(offered(card)[0], MERGE_OPTION_ID, "{}", card.body_html);
        self.store
            .writer()
            .answer_decision(card.id, MERGE_OPTION_ID, None)
            .await
            .unwrap();
        self.forge.merge_answered(card.id).await.unwrap()
    }

    fn completions(&self) -> usize {
        self.azure.lock().completions.len()
    }

    fn move_the_branch(&self) -> String {
        git(
            &self.worktree,
            &["commit", "-q", "--allow-empty", "-m", "from someone else"],
        );
        let moved = git(&self.worktree, &["rev-parse", "HEAD"]);
        let branch = self.azure.lock().request.as_ref().unwrap()["sourceRefName"]
            .as_str()
            .unwrap()
            .to_owned();
        git(
            &self.worktree,
            &[
                "push",
                "-q",
                self.remote.to_str().unwrap(),
                &format!("HEAD:{branch}"),
            ],
        );
        assert_eq!(git(&self.remote, &["rev-parse", &branch]), moved);
        git(&self.worktree, &["reset", "-q", "--hard", &self.head]);
        moved
    }
}

fn offered(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn escaped(text: &str) -> String {
    text.replace('\'', "&#39;")
}

fn status(id: i64, name: &str, state: &str) -> Value {
    json!({ "id": id, "state": state, "context": { "name": name, "genre": "build" } })
}

fn evaluation(kind: &str, status: &str, blocking: bool, settings: &Value) -> Value {
    json!({
        "status": status,
        "configuration": {
            "isEnabled": true,
            "isBlocking": blocking,
            "type": { "id": kind, "displayName": "Policy" },
            "settings": settings,
        },
    })
}

#[tokio::test]
async fn an_azure_devops_task_is_opened_shown_and_merged_at_the_commit_on_its_card() {
    let fixture = Fixture::opened().await;
    let opened = fixture.status().await;
    let url = fixture.azure.request_url();
    assert_eq!((opened.number, &opened.url), (7, &url));
    assert_eq!(
        (&opened.head, opened.base.as_str()),
        (&fixture.head, "main")
    );
    assert_eq!(opened.words, HostWords::AZURE_DEVOPS);

    let card = fixture.card().await;
    assert_eq!(offered(&card), [MERGE_OPTION_ID, DISCARD_OPTION_ID]);
    for expected in [
        "Pull request !7",
        "on Azure DevOps",
        &url,
        "build/ci: passed",
    ] {
        assert!(card.body_html.contains(expected), "{}", card.body_html);
    }
    assert!(!card.body_html.contains("GitHub"), "{}", card.body_html);

    let outcome = fixture.press(&card).await;

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fixture.azure.lock().completions,
        [json!({
            "status": "completed",
            "lastMergeSourceCommit": { "commitId": fixture.head },
            "completionOptions": {
                "mergeStrategy": "squash",
                "bypassPolicy": false,
                "deleteSourceBranch": false,
                "transitionWorkItems": false,
            },
        })]
    );
    let finish = fixture.forge.merge_card(fixture.task, None).await.unwrap();
    let MergeCardOutcome::Finish(ending) = finish else {
        panic!("expected the task to finish, got {finish:?}");
    };
    assert_eq!(ending.kind, EndingKind::Merged);
}

#[tokio::test]
async fn a_branch_that_moved_before_the_press_is_not_merged() {
    let fixture = Fixture::opened().await;
    let card = fixture.card().await;
    let moved = fixture.move_the_branch();

    let outcome = fixture.press(&card).await;

    let MergeOutcome::Refused { reason } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert!(reason.contains(&moved[..12]), "{reason}");
    assert_eq!(fixture.completions(), 0);
}

#[tokio::test]
async fn a_branch_that_moves_during_the_press_is_refused_by_azure_devops() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().on_complete = OnComplete::Move;

    let outcome = fixture.press_merge().await;

    let MergeOutcome::Refused { reason } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert!(
        reason.starts_with("Azure DevOps refused the merge, and nothing was merged."),
        "{reason}"
    );
    assert!(reason.contains("TF401192"), "{reason}");
    fixture.azure.lock().on_complete = OnComplete::Merge;
    assert!(matches!(
        fixture.press_merge().await,
        MergeOutcome::Merged { .. }
    ));
    assert_eq!(fixture.completions(), 2);
}

#[tokio::test]
async fn a_policy_refusal_and_a_dropped_merge_can_be_pressed_again() {
    let fixture = Fixture::opened().await;
    for (on_complete, expected) in [
        (OnComplete::Forbid, "explicit override to bypass policies"),
        (OnComplete::Drop, "did not start the merge"),
        (
            OnComplete::AnswerFailure {
                status: "conflicts",
                message: "",
            },
            "Azure DevOps says that the pull request conflicts with its target branch.",
        ),
        (
            OnComplete::AnswerFailure {
                status: "rejectedByPolicy",
                message: "The build expired.",
            },
            "Azure DevOps reports the merge state as rejectedByPolicy: The build expired.",
        ),
        (
            OnComplete::AnswerFailure {
                status: "failure",
                message: "The repository is locked.",
            },
            "Azure DevOps reports the merge state as failure: The repository is locked.",
        ),
    ] {
        fixture.azure.lock().on_complete = on_complete;
        let outcome = fixture.press_merge().await;
        let MergeOutcome::Refused { reason } = outcome else {
            panic!("expected a refusal, got {outcome:?}");
        };
        assert!(reason.contains(expected), "{reason}");
        assert!(!reason.contains(".."), "{reason}");
        fixture.azure.set("mergeStatus", json!("succeeded"));
    }
    assert_eq!(
        offered(&fixture.card().await),
        [MERGE_OPTION_ID, DISCARD_OPTION_ID]
    );
}

#[tokio::test]
async fn the_message_of_a_merge_that_failed_later_is_shown() {
    for status in ["rejectedByPolicy", "failure"] {
        let fixture = Fixture::opened().await;
        fixture
            .azure
            .set("mergeFailureMessage", json!("The build expired."));
        fixture.azure.lock().on_complete = OnComplete::FailLater { reads: 1, status };
        let expected =
            format!("Azure DevOps reports the merge state as {status}: The build expired.");

        let outcome = fixture.press_merge().await;

        let MergeOutcome::Refused { reason } = outcome else {
            panic!("{status}: expected a refusal, got {outcome:?}");
        };
        assert!(reason.ends_with(&expected), "{reason}");
        let card = fixture.card().await;
        assert!(card.body_html.contains(&expected), "{}", card.body_html);
    }
}

#[tokio::test]
async fn a_merge_that_finishes_later_is_followed_to_its_end() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().on_complete = OnComplete::MergeLater { reads: 2 };

    let outcome = fixture.press_merge().await;

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.completions(), 1);
}

#[tokio::test]
async fn a_merge_without_a_clear_end_is_never_sent_twice() {
    for on_complete in [OnComplete::MergeLater { reads: 50 }, OnComplete::Fail] {
        let fixture = Fixture::opened().await;
        fixture.azure.lock().on_complete = on_complete;

        let outcome = fixture.press_merge().await;

        let MergeOutcome::Unclear { reason } = outcome else {
            panic!("expected an unclear merge, got {outcome:?}");
        };
        assert!(reason.contains("Azure DevOps"), "{reason}");
        assert_eq!(
            offered(&fixture.card().await),
            [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]
        );
        assert_eq!(fixture.completions(), 1);
    }
}

#[tokio::test]
async fn a_queued_merge_that_fails_is_a_refusal_with_the_reason_of_azure_devops() {
    for (status, expected) in [
        ("conflicts", "The pull request conflicts with main."),
        (
            "rejectedByPolicy",
            "The repository's rules on Azure DevOps block this merge.",
        ),
        ("failure", "merge state as failure"),
    ] {
        for reads in [1, 20] {
            let fixture = Fixture::opened().await;
            fixture.azure.lock().on_complete = OnComplete::FailLater { reads, status };

            let outcome = fixture.press_merge().await;

            if reads == 1 {
                let MergeOutcome::Refused { reason } = outcome else {
                    panic!("{status}: expected a refusal, got {outcome:?}");
                };
                assert!(
                    reason.starts_with("Azure DevOps refused the merge, and nothing was merged."),
                    "{reason}"
                );
                assert!(reason.contains(expected), "{reason}");
            } else {
                assert!(
                    matches!(outcome, MergeOutcome::Unclear { .. }),
                    "{status}: {outcome:?}"
                );
                for _ in 0..reads {
                    fixture.forge.refresh(fixture.task).await.unwrap();
                }
            }
            let card = fixture.card().await;
            assert!(
                card.body_html.contains(&escaped(expected)),
                "{}",
                card.body_html
            );
            assert!(
                !card.body_html.contains("will not send the merge again"),
                "{}",
                card.body_html
            );
            assert_eq!(offered(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);
            assert_eq!(fixture.completions(), 1);

            fixture.azure.set("mergeStatus", json!("succeeded"));
            fixture.azure.lock().on_complete = OnComplete::Fail;
            let MergeOutcome::Unclear { reason } = fixture.press_merge().await else {
                panic!("{status}: expected an unclear merge");
            };
            assert!(reason.contains("the answer was lost"), "{reason}");
            assert_eq!(fixture.completions(), 2);
        }
    }
}

#[tokio::test]
async fn a_merge_that_may_still_be_running_is_not_taken_as_failed() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().on_complete = OnComplete::MergeLater { reads: 1000 };
    let outcome = fixture.press_merge().await;
    assert!(
        matches!(outcome, MergeOutcome::Unclear { .. }),
        "{outcome:?}"
    );
    let old = "b".repeat(40);
    for (status, merged_from) in [
        ("conflicts", &old),
        ("queued", &fixture.head),
        ("succeeded", &fixture.head),
        ("soon", &fixture.head),
    ] {
        fixture.azure.set("mergeStatus", json!(status));
        fixture
            .azure
            .set("lastMergeSourceCommit", json!({ "commitId": merged_from }));

        fixture.forge.refresh(fixture.task).await.unwrap();
        let card = fixture.card().await;

        assert!(
            card.body_html.contains("will not send the merge again"),
            "{status}: {}",
            card.body_html
        );
        assert_eq!(offered(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);
    }
    assert_eq!(fixture.completions(), 1);
}

#[tokio::test]
async fn a_push_while_azure_devops_still_merges_is_not_taken_as_nothing_merged() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().on_complete = OnComplete::MergeLaterAfterPush { reads: 12 };
    let card = fixture.card().await;

    let outcome = fixture.press(&card).await;

    let MergeOutcome::Unclear { reason } = outcome else {
        panic!("expected an unclear merge, got {outcome:?}");
    };
    assert!(
        reason.contains("Azure DevOps accepted the merge"),
        "{reason}"
    );
    let again = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(matches!(again, MergeOutcome::Unclear { .. }), "{again:?}");
    let mut last = None;
    for _ in 0..12 {
        last = fixture.forge.refresh(fixture.task).await.unwrap();
    }
    let Some(MergeCardOutcome::Finish(ending)) = last else {
        panic!("expected the task to finish, got {last:?}");
    };
    assert_eq!(
        (ending.kind, &ending.head),
        (EndingKind::Merged, &fixture.head)
    );
    assert_eq!(fixture.completions(), 1);
}

#[tokio::test]
async fn a_merge_whose_answer_was_lost_is_found_again() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().on_complete = OnComplete::MergeThenFail;

    let outcome = fixture.press_merge().await;

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.completions(), 1);
}

#[tokio::test]
async fn a_pull_request_whose_creation_answer_was_lost_is_found_and_a_fork_is_not_taken() {
    let fixture = Fixture::connected().await;
    {
        let mut azure = fixture.azure.lock();
        azure.fail_create = true;
        azure.fork_first = true;
    }

    let opened = fixture.open().await.unwrap();

    assert_eq!(opened.url, fixture.azure.request_url());
    let created = fixture
        .azure
        .lock()
        .calls
        .iter()
        .filter(|call| call.starts_with("POST"))
        .count();
    assert_eq!(created, 1);
}

#[tokio::test]
async fn nothing_is_pushed_before_the_organization_is_connected() {
    let fixture = Fixture::unconnected().await;

    let error = fixture.open().await.unwrap_err();

    assert!(matches!(error, Error::NotConnected { .. }), "{error}");
    assert!(
        error.to_string().contains(&fixture.azure.address),
        "{error}"
    );
    fixture.azure.connect(&fixture.store).await;
    let without_key = fixture.forge.clone().with_keys(Keys::default());
    let error = without_key
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Key(KeyRefusal::Missing(_))),
        "{error}"
    );
    assert!(fixture.azure.lock().calls.is_empty());
    assert_eq!(git(&fixture.remote, &["branch", "--list"]), "main");
}

#[tokio::test]
async fn a_token_that_is_not_accepted_is_told_without_showing_it() {
    let fixture = Fixture::opened().await;
    let card = fixture.card().await;
    fixture.azure.lock().accepts_token = false;

    let error = fixture.open().await.unwrap_err();
    let shown = fixture.card().await;

    assert!(matches!(error, Error::TokenRefused { .. }), "{error}");
    assert_ne!(shown.id, card.id);
    assert!(
        shown
            .body_html
            .contains("does not accept the saved access token"),
        "{}",
        shown.body_html
    );
    for text in [error.to_string(), format!("{error:?}"), shown.body_html] {
        assert!(!text.contains(TOKEN), "{text}");
    }
}

#[tokio::test]
async fn the_state_of_the_pull_request_decides_if_merge_is_offered() {
    let fixture = Fixture::opened().await;
    for (field, value, expected) in [
        ("isDraft", json!(true), "is a draft"),
        ("mergeStatus", json!("conflicts"), "conflicts with main"),
        ("mergeStatus", json!("queued"), "still working out"),
        (
            "mergeStatus",
            json!("rejectedByPolicy"),
            "rules on Azure DevOps",
        ),
        ("mergeStatus", json!("soon"), "merge state as soon"),
        ("autoCompleteSetBy", json!({ "id": "someone" }), "by itself"),
        (
            "reviewers",
            json!([{ "vote": 10 }, { "vote": -5 }]),
            "asked for changes",
        ),
        ("status", json!("paused"), "as paused"),
    ] {
        let before = fixture.azure.lock().request.clone().unwrap();
        fixture.azure.set(field, value);
        let problem = fixture.status().await.readiness_problem().unwrap();
        assert!(problem.contains(expected), "{field}: {problem}");
        fixture.azure.lock().request = Some(before);
    }
    assert_eq!(fixture.status().await.readiness_problem(), None);
}

#[tokio::test]
async fn a_merge_result_for_an_older_commit_is_not_taken_as_ready() {
    let fixture = Fixture::opened().await;
    let old = "b".repeat(40);
    fixture
        .azure
        .set("lastMergeSourceCommit", json!({ "commitId": old }));

    let status = fixture.status().await;

    assert_eq!(status.head, fixture.head);
    assert!(
        status
            .readiness_problem()
            .unwrap()
            .contains("still working out"),
    );
}

#[tokio::test]
async fn branch_policies_are_checks_or_reviews() {
    let fixture = Fixture::opened().await;
    let named = json!({ "displayName": "Unit tests" });
    let none = json!({});
    for (policy, expected) in [
        (
            evaluation(BUILD, "rejected", true, &named),
            Some("failed: Unit tests"),
        ),
        (
            evaluation(BUILD, "running", true, &named),
            Some("still running: Unit tests"),
        ),
        (
            evaluation(BUILD, "queued", false, &named),
            Some("still running: Unit tests"),
        ),
        (evaluation(BUILD, "new", true, &named), Some("does not say")),
        (
            evaluation(BUILD, "broken", true, &none),
            Some("failed: Policy"),
        ),
        (evaluation(BUILD, "approved", true, &named), None),
        (evaluation(BUILD, "notApplicable", true, &named), None),
        (
            evaluation(REVIEWERS, "queued", true, &none),
            Some("approving review"),
        ),
        (evaluation(REVIEWERS, "queued", false, &none), None),
        (evaluation(REVIEWERS, "approved", true, &none), None),
        (
            evaluation(
                STRATEGY,
                "approved",
                true,
                &json!({ "allowSquash": false, "allowRebase": true }),
            ),
            Some("does not allow squash"),
        ),
        (
            evaluation(STRATEGY, "approved", true, &json!({ "allowSquash": true })),
            None,
        ),
        (
            evaluation(
                STRATEGY,
                "approved",
                true,
                &json!({ "useSquashMerge": true }),
            ),
            None,
        ),
    ] {
        fixture.azure.lock().evaluations = vec![policy.clone()];
        let problem = fixture.status().await.readiness_problem();
        match expected {
            Some(expected) => assert!(
                problem
                    .as_deref()
                    .is_some_and(|text| text.contains(expected)),
                "{policy}: {problem:?}"
            ),
            None => assert_eq!(problem, None, "{policy}"),
        }
    }
}

#[tokio::test]
async fn only_the_newest_statuses_of_the_shown_commit_count() {
    let fixture = Fixture::opened().await;
    let on_push = |id: i64, name: &str, state: &str, push: i64| {
        let mut status = status(id, name, state);
        status["iterationId"] = json!(push);
        status
    };
    {
        let mut azure = fixture.azure.lock();
        azure.iterations = vec![
            json!({ "id": 1, "sourceRefCommit": { "commitId": "b".repeat(40) } }),
            json!({ "id": 2, "sourceRefCommit": { "commitId": fixture.head } }),
        ];
        azure.request_statuses = vec![
            on_push(1, "old", "succeeded", 1),
            on_push(2, "lint", "failed", 2),
            on_push(3, "lint", "succeeded", 2),
            on_push(4, "skipped", "notApplicable", 2),
        ];
    }
    let names = |status: &PullRequest| {
        status
            .checks
            .iter()
            .map(|check| format!("{} {}", check.name, check.state.as_str()))
            .collect::<Vec<_>>()
    };

    let status = fixture.status().await;
    assert_eq!(names(&status), ["build/lint passed", "build/ci passed"]);
    assert_eq!(status.readiness_problem(), None);

    fixture.azure.lock().commit_statuses = vec![self::status(9, "ci", "error")];
    assert_eq!(
        fixture.status().await.readiness_problem().unwrap(),
        "These checks failed: build/ci."
    );
}

#[tokio::test]
async fn an_abandoned_pull_request_is_closed_in_the_words_of_azure_devops() {
    let fixture = Fixture::opened().await;
    fixture.azure.set("status", json!("abandoned"));

    let card = fixture.card().await;

    assert!(
        card.body_html
            .contains("The pull request was closed on Azure DevOps without merging."),
        "{}",
        card.body_html
    );
}

#[tokio::test]
async fn a_recorded_github_pull_request_stays_with_gh_when_origin_moves_to_azure_devops() {
    let fixture = Fixture::connected().await;
    let url = "https://github.com/acme/demo/pull/7";
    fixture
        .store
        .writer()
        .record_pull_request_opened(
            fixture.task,
            url.to_owned(),
            fixture.head.clone(),
            7,
            "crewdeck/task".to_owned(),
        )
        .await
        .unwrap();

    let error = fixture.open().await.unwrap_err();

    assert!(matches!(error, Error::GhMissing { .. }), "{error}");
    assert!(fixture.azure.lock().calls.is_empty());
}

#[tokio::test]
async fn a_token_is_checked_with_one_read_before_it_is_saved() {
    let fixture = Fixture::unconnected().await;
    let check = async |token: &str| {
        check_code_host_token(
            CodeHostKind::AzureDevOps,
            &fixture.azure.address,
            &SecretText::new(token.to_owned()),
        )
        .await
    };

    check(TOKEN).await.unwrap();
    assert_eq!(
        fixture.azure.lock().calls,
        ["GET /_apis/git/repositories?api-version=7.1"]
    );
    let error = check("another-token").await.unwrap_err();
    assert!(matches!(error, Error::TokenRefused { .. }), "{error}");
}

#[tokio::test]
async fn a_sign_in_page_instead_of_an_answer_is_a_refused_token() {
    let fixture = Fixture::opened().await;
    fixture.azure.lock().shows_sign_in_page = true;

    let error = fixture.open().await.unwrap_err();

    assert!(matches!(error, Error::TokenRefused { .. }), "{error}");
}

#[tokio::test]
async fn an_azure_devops_origin_without_a_repository_is_explained() {
    let fixture = Fixture::connected().await;
    let origin = "https://dev.azure.com/example/Shop";
    git(&fixture.worktree, &["remote", "set-url", "origin", origin]);

    let error = fixture.open().await.unwrap_err().to_string();

    assert!(error.contains("shows under Clone"), "{error}");
}

#[tokio::test]
async fn a_ready_pull_request_that_is_behind_its_target_does_not_allow_a_shared_card() {
    let fixture = Fixture::opened().await;
    fixture.azure.set("mergeStatus", json!("succeeded"));
    fixture.card().await;
    let reader = fixture.store.reader().unwrap();
    let project = reader.projects().unwrap().remove(0);
    let offer = offered_merge(
        &reader.events(fixture.task).unwrap(),
        &reader.cards(fixture.task).unwrap(),
    )
    .unwrap();
    let repo = Path::new(&project.repo_path);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    git(repo, &["push", "-q", "origin", "main"]);
    let moved = git(repo, &["rev-parse", "main"]);
    let calls = fixture.azure.lock().calls.len();

    let reason = fixture
        .forge
        .keeps_apart(&project, &[offer], &moved)
        .await
        .unwrap()
        .unwrap();

    assert!(
        reason.contains(
            "crewdeck does not know whether Azure DevOps merges a pull request into main when its branch is not up to date with main."
        ),
        "{reason}"
    );
    assert_eq!(fixture.azure.lock().calls.len(), calls);
    assert_eq!(offered(&fixture.card().await)[0], MERGE_OPTION_ID);
}

#[tokio::test]
async fn one_task_opens_a_draft_and_a_ready_pull_request_on_azure_devops() {
    let fixture = Fixture::connected().await;
    let (task, head) = (fixture.task, fixture.head.as_str());
    git(
        &fixture.remote,
        &[
            "update-ref",
            "refs/heads/test/integration",
            "refs/heads/main",
        ],
    );
    let asked = FirstPullRequest {
        draft: true,
        label: Some("bug".to_owned()),
        assignee: Some("mona".to_owned()),
    };
    let first = fixture.forge.open_first_pr(task, head, &asked).await;
    let first = first.unwrap();
    let ready = SecondCommit {
        target: head.to_owned(),
        head: head.to_owned(),
        made: SecondCommitMade::TaskBranch,
    };
    let open_second = async |commit: &SecondCommit| {
        fixture
            .forge
            .open_second_pr(task, "test/integration", head, commit)
            .await
            .unwrap()
    };
    let second = open_second(&ready).await;

    assert_eq!((first.number, first.readiness.draft), (7, true));
    assert_eq!((second.number, second.readiness.draft), (8, false));
    let created = fixture.azure.lock().created.clone();
    assert_eq!(created.len(), 2);
    assert_eq!(created[0]["isDraft"], true);
    assert_eq!(created[0]["labels"], json!([{ "name": "bug" }]));
    assert_eq!(created[1]["targetRefName"], "refs/heads/test/integration");
    assert_eq!(created[1].get("isDraft"), None);
    assert_eq!(created[1].get("labels"), None);

    let first = fixture.forge.mark_first_pr_ready(task).await.unwrap();
    assert!(!first.readiness.draft);
    let tree = format!("{head}^{{tree}}");
    let own = git(
        &fixture.worktree,
        &["commit-tree", "-p", "main", "-m", "own change", &tree],
    );
    let moved = open_second(&SecondCommit {
        head: own.clone(),
        made: SecondCommitMade::OwnChange,
        ..ready
    })
    .await;
    assert_eq!((moved.number, moved.head), (9, own));
    assert_eq!(
        fixture.azure.lock().changes,
        [
            (7, json!({ "isDraft": false })),
            (8, json!({ "status": "abandoned" }))
        ]
    );
    assert_eq!(fixture.completions(), 0);
}

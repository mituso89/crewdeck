#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

#[path = "support/gitlab.rs"]
mod fake;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use axum::http::Method;
use crewdeck_forge::{
    CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID, Error, FirstPullRequest, Forge, HostWords,
    MERGE_OPTION_ID, MergeCardOutcome, MergeOutcome, PullRequest, offered_merge,
};
use crewdeck_git::{Git, SecondCommit, SecondCommitMade};
use crewdeck_store::Store;
use crewdeck_types::{
    Card, CardShape, CareLevel, CodeHostKind, KeyAnswer, KeyLink, KeyRefusal, KeySource, Keys,
    ManualClock, PullRequestNeed, TaskEventKind, TaskId,
};
use fake::{FakeGitLab, OnMerge, TOKEN, pipeline};
use serde_json::{Value, json};
use tempfile::TempDir;

const AFTER_GRACE_MS: i64 = 100_000;

struct NoKey(KeyRefusal);

impl KeySource for NoKey {
    fn key<'a>(&'a self, _link: &'a KeyLink) -> KeyAnswer<'a> {
        Box::pin(async move { Err(self.0.clone()) })
    }
}

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    worktrees: PathBuf,
    store: Arc<Store>,
    clock: ManualClock,
    gitlab: FakeGitLab,
    forge: Forge,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let remote = temp.path().join("remote.git");
        let worktrees = temp.path().join("worktrees");
        fs::create_dir(&repo).unwrap();
        let remote_text = remote.to_string_lossy().into_owned();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["init", "-q", "--bare", &remote_text]);
        for (name, value) in [
            ("user.name", "crewdeck test"),
            ("user.email", "crewdeck@example.test"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", name, value]);
        }
        fs::write(repo.join("initial.txt"), "initial\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "initial"]);
        let gitlab = FakeGitLab::start(remote.clone()).await;
        let origin = gitlab.origin();
        git(&repo, &["remote", "add", "origin", &origin]);
        let instead = format!("url.{remote_text}.insteadOf");
        git(&repo, &["config", &instead, &origin]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        let clock = ManualClock::new(10_000);
        let path = temp.path().join("crewdeck.db");
        let store = Arc::new(Store::open_with_clock(path, Arc::new(clock.clone())).unwrap());
        let keys = gitlab.connect(&store).await;
        let forge = forge(&store, &worktrees, &keys);
        Self {
            _temp: temp,
            repo,
            worktrees,
            store,
            clock,
            gitlab,
            forge,
        }
    }

    async fn finished_task(&self) -> (TaskId, PathBuf, String) {
        let writer = self.store.writer();
        let project = writer
            .create_project("demo", self.repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        writer
            .set_project_care(project.id, CareLevel::Quick)
            .await
            .unwrap();
        let task = writer
            .create_task(project.id, "Fix the bug", "task brief")
            .await
            .unwrap();
        let worktree = Git::new(self.repo.clone(), self.worktrees.clone())
            .create_worktree(task.id, "main")
            .await
            .unwrap();
        let head = commit(&worktree.path, "feature.txt", "feature\n");
        (task.id, worktree.path, head)
    }

    async fn opened(&self) -> (TaskId, String, PullRequest) {
        let (task, _, head) = self.finished_task().await;
        let request = self.forge.open_pr(task, &head).await.unwrap();
        self.clock.advance_to(AFTER_GRACE_MS);
        (task, head, request)
    }

    async fn card(&self, task: TaskId) -> (Card, Option<String>) {
        match self.forge.merge_card(task, None).await.unwrap() {
            MergeCardOutcome::Waiting { card, problem, .. } => (card, problem),
            other => panic!("expected a waiting card, got {other:?}"),
        }
    }

    async fn press(&self, task: TaskId, option: &str) -> MergeOutcome {
        let (card, problem) = self.card(task).await;
        assert!(options(&card).contains(&option.to_owned()), "{problem:?}");
        self.store
            .writer()
            .answer_decision(card.id, option, None)
            .await
            .unwrap();
        self.forge.merge_answered(card.id).await.unwrap()
    }

    fn merges(&self) -> usize {
        self.gitlab.calls(&Method::PUT, "/merge").len()
    }

    fn need(&self, task: TaskId) -> Option<PullRequestNeed> {
        let events = self.store.reader().unwrap().events(task).unwrap();
        events.iter().rev().find_map(|event| match &event.kind {
            TaskEventKind::PullRequestMergeCardPosted { need, .. } => Some(*need),
            _ => None,
        })?
    }
}

fn forge(store: &Arc<Store>, worktrees: &Path, keys: &Keys) -> Forge {
    Forge::new(Arc::clone(store), worktrees)
        .with_gh_search_path("")
        .with_keys(keys.clone())
        .with_read_delay(Duration::from_millis(1))
        .with_answer_timeout(Duration::from_millis(1_500))
}

fn options(card: &Card) -> Vec<String> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.clone()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) -> String {
    fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn a_task_is_opened_shown_and_merged_as_a_merge_request() {
    let fixture = Fixture::new().await;
    let (task, head, request) = fixture.opened().await;

    assert_eq!(request.url, fixture.gitlab.request_url());
    assert_eq!(request.words, HostWords::GITLAB);
    assert_eq!((request.number, request.head.as_str()), (7, head.as_str()));
    let created = fixture.gitlab.calls(&Method::POST, "/merge_requests");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].body["title"], "Fix the bug");
    assert_eq!(created[0].body["target_branch"], "main");
    let description = created[0].body["description"].as_str().unwrap();
    assert!(description.contains("This merge request has 1 commit"));

    let (card, problem) = fixture.card(task).await;
    assert_eq!(problem, None);
    for shown in [
        "Merge request !7 into <code>main</code>",
        "Merge squashes exactly this commit into <code>main</code> on GitLab.",
        "<li>pipeline: passed</li>",
    ] {
        assert!(
            card.body_html.contains(shown),
            "{shown}: {}",
            card.body_html
        );
    }
    assert!(!card.body_html.contains("GitHub"), "{}", card.body_html);
    assert!(
        !card.body_html.contains("ull request"),
        "{}",
        card.body_html
    );

    let merged = fixture.press(task, MERGE_OPTION_ID).await;
    assert_eq!(
        merged,
        MergeOutcome::Merged {
            url: request.url,
            head: head.clone()
        }
    );
    let merges = fixture.gitlab.calls(&Method::PUT, "/merge");
    assert_eq!(merges.len(), 1);
    assert_eq!(
        merges[0].body,
        json!({"sha": head, "squash": true, "should_remove_source_branch": false})
    );
}

#[tokio::test]
async fn an_existing_request_is_used_again_but_never_one_from_a_fork() {
    let fixture = Fixture::new().await;
    let (task, _, head) = fixture.finished_task().await;
    fixture.gitlab.script().lose_create_answer = true;
    let request = fixture.forge.open_pr(task, &head).await.unwrap();
    assert_eq!(request.url, fixture.gitlab.request_url());
    let creates = || fixture.gitlab.calls(&Method::POST, "/merge_requests").len();
    assert_eq!(creates(), 1);
    let looked = fixture.gitlab.calls(&Method::GET, "/merge_requests");
    assert_eq!(looked.len(), 2);
    let branch = Git::branch_name(task).replace('/', "%2F");
    assert_eq!(
        looked[0].query,
        format!("state=opened&source_branch={branch}&per_page=100")
    );

    let other = Fixture::new().await;
    let (task, _, head) = other.finished_task().await;
    other.gitlab.script().requests = vec![json!({
        "iid": 7, "state": "opened", "source_branch": Git::branch_name(task),
        "target_branch": "main", "source_project_id": 99, "target_project_id": 5
    })];
    let error = other.forge.open_pr(task, &head).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("GitLab answered with HTTP 409: Another open merge request already exists"),
        "{error}"
    );
}

#[tokio::test]
async fn a_branch_that_gitlab_does_not_show_yet_is_waited_for() {
    let unseen = json!({"source_branch": ["does not exist"]});
    let creates = |fixture: &Fixture| {
        let calls = fixture.gitlab.calls(&Method::POST, "/merge_requests");
        calls.len()
    };

    let slow = Fixture::new().await;
    let (task, _, head) = slow.finished_task().await;
    slow.gitlab.script().refuse_create = vec![unseen.clone(); 2];
    let request = slow.forge.open_pr(task, &head).await.unwrap();
    assert_eq!(request.url, slow.gitlab.request_url());
    assert_eq!(request.head, head);
    assert_eq!(creates(&slow), 3);
    assert_eq!(slow.gitlab.calls(&Method::GET, "/merge_requests").len(), 3);

    let stuck = Fixture::new().await;
    let (task, _, head) = stuck.finished_task().await;
    stuck.gitlab.script().refuse_create = vec![unseen; 100];
    let error = stuck.forge.open_pr(task, &head).await.unwrap_err();
    let error = error.to_string();
    assert!(error.contains(&Git::branch_name(task)), "{error}");
    assert!(error.contains("try again"), "{error}");
    assert!(creates(&stuck) < 100);
    stuck.gitlab.script().refuse_create.clear();
    let request = stuck.forge.open_pr(task, &head).await.unwrap();
    assert_eq!(request.url, stuck.gitlab.request_url());

    let refused = Fixture::new().await;
    let (task, _, head) = refused.finished_task().await;
    refused.gitlab.script().refuse_create = vec![json!({"target_branch": ["does not exist"]})];
    let error = refused.forge.open_pr(task, &head).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "GitLab answered with HTTP 400: target_branch: does not exist"
    );
    assert_eq!(creates(&refused), 1);
}

#[tokio::test]
async fn only_the_pipeline_of_the_shown_commit_counts() {
    let fixture = Fixture::new().await;
    let (task, head, _) = fixture.opened().await;
    let old = "b".repeat(40);

    fixture
        .gitlab
        .set("head_pipeline", pipeline(&old, "success"));
    let (card, problem) = fixture.card(task).await;
    assert_eq!(problem, None);
    assert!(
        card.body_html
            .contains("reported no checks for this commit"),
        "{}",
        card.body_html
    );

    let mut merged_result = pipeline(&old, "failed");
    merged_result["ref"] = json!("refs/merge-requests/7/merge");
    fixture.gitlab.set("head_pipeline", merged_result);
    fixture.gitlab.script().parents = vec!["c".repeat(40), "d".repeat(40)];
    assert_eq!(fixture.card(task).await.1, None);
    fixture.gitlab.script().parents = vec!["c".repeat(40), head.clone()];
    let (_, problem) = fixture.card(task).await;
    assert_eq!(problem.as_deref(), Some("These checks failed: pipeline."));

    fixture.gitlab.script().requests[0]
        .as_object_mut()
        .unwrap()
        .remove("head_pipeline");
    let (card, problem) = fixture.card(task).await;
    assert_eq!(
        problem.as_deref(),
        Some("GitLab does not say if these checks passed: pipeline.")
    );
    assert_eq!(options(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);

    fixture
        .gitlab
        .set("head_pipeline", pipeline(&head, "manual"));
    let (_, problem) = fixture.card(task).await;
    assert!(problem.unwrap().contains("waits for a manual job"));
}

#[tokio::test]
async fn a_failed_pipeline_blocks_the_merge_even_when_gitlab_would_allow_it() {
    let fixture = Fixture::new().await;
    let (task, head, _) = fixture.opened().await;
    fixture
        .gitlab
        .set("head_pipeline", pipeline(&head, "failed"));
    fixture.gitlab.script().statuses = json!([
        {"name": "lint", "status": "failed", "allow_failure": false, "target_url": null},
        {"name": "flaky", "status": "failed", "allow_failure": true, "target_url": null},
        {"name": "build", "status": "success", "allow_failure": false, "target_url": null}
    ]);
    let (card, problem) = fixture.card(task).await;
    assert_eq!(problem.as_deref(), Some("These checks failed: lint."));
    assert_eq!(options(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);
    assert_eq!(fixture.need(task), Some(PullRequestNeed::FailedCheck));

    fixture
        .gitlab
        .set("head_pipeline", pipeline(&head, "running"));
    let (_, problem) = fixture.card(task).await;
    assert_eq!(
        problem.as_deref(),
        Some("These checks are still running: pipeline.")
    );
    assert_eq!(fixture.need(task), None);
}

#[tokio::test]
async fn every_reason_not_to_merge_is_told_in_plain_words() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    let ready = fixture.gitlab.script().requests[0].clone();
    let cases: [(&str, Value, &str); 8] = [
        ("draft", json!(true), "The merge request is a draft."),
        ("has_conflicts", json!(true), "conflicts with main"),
        (
            "merge_when_pipeline_succeeds",
            json!(true),
            "already set to merge this merge request by itself",
        ),
        (
            "user",
            json!({"can_merge": false}),
            "Your GitLab account is not allowed to merge",
        ),
        (
            "detailed_merge_status",
            json!("not_approved"),
            "needs an approving review on GitLab",
        ),
        (
            "detailed_merge_status",
            json!("requested_changes"),
            "A reviewer on GitLab asked for changes",
        ),
        (
            "detailed_merge_status",
            json!("discussions_not_resolved"),
            "GitLab reports the merge state as discussions not resolved",
        ),
        (
            "detailed_merge_status",
            json!("a_state_from_the_future"),
            "GitLab reports the merge state as a state from the future",
        ),
    ];
    for (field, value, expected) in cases {
        fixture.gitlab.script().requests = vec![ready.clone()];
        fixture.gitlab.set(field, value);
        let (card, problem) = fixture.card(task).await;
        let problem = problem.unwrap();
        assert!(problem.contains(expected), "{expected}: {problem}");
        assert!(!options(&card).contains(&MERGE_OPTION_ID.to_owned()));
    }
    fixture.gitlab.script().requests = vec![ready];
    for (field, value, expected) in [
        ("squash_option", json!("never"), "does not allow squash"),
        ("merge_trains_enabled", json!(true), "uses a merge queue"),
    ] {
        let before = fixture.gitlab.script().project.clone();
        fixture.gitlab.script().project[field] = value;
        let problem = fixture.card(task).await.1.unwrap();
        assert!(problem.contains(expected), "{expected}: {problem}");
        fixture.gitlab.script().project = before;
    }
    assert_eq!(fixture.merges(), 0);
}

#[tokio::test]
async fn a_clear_refusal_merges_nothing_and_can_be_tried_again() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    for status in [401, 405, 409, 422] {
        fixture.gitlab.script().on_merge = OnMerge::Answer(status);
        let outcome = fixture.press(task, MERGE_OPTION_ID).await;
        let MergeOutcome::Refused { reason } = outcome else {
            panic!("{status}: {outcome:?}");
        };
        assert!(
            reason.starts_with("GitLab refused the merge, and nothing was merged."),
            "{reason}"
        );
    }
    assert_eq!(fixture.merges(), 4);
    fixture.gitlab.script().on_merge = OnMerge::Merge;
    let outcome = fixture.press(task, MERGE_OPTION_ID).await;
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn a_lost_answer_is_settled_by_reading_and_never_by_a_second_merge() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    fixture.gitlab.script().on_merge = OnMerge::MergeAndLoseTheAnswer;
    let outcome = fixture.press(task, MERGE_OPTION_ID).await;
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges(), 1);

    let hanging = Fixture::new().await;
    let (task, _, _) = hanging.opened().await;
    hanging.gitlab.script().on_merge = OnMerge::Hang;
    let outcome = hanging.press(task, MERGE_OPTION_ID).await;
    assert!(
        matches!(outcome, MergeOutcome::Unclear { .. }),
        "{outcome:?}"
    );
    let (card, problem) = hanging.card(task).await;
    let problem = problem.unwrap();
    assert!(
        problem.contains("will not send the merge again") && problem.contains("on GitLab"),
        "{problem}"
    );
    assert_eq!(options(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);

    hanging.gitlab.set("has_conflicts", json!(true));
    hanging
        .gitlab
        .set("detailed_merge_status", json!("conflict"));
    hanging.forge.refresh(task).await.unwrap();
    let (card, problem) = hanging.card(task).await;
    let problem = problem.unwrap();
    assert!(
        problem.contains("will not send the merge again"),
        "{problem}"
    );
    assert_eq!(options(&card), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);
    assert_eq!(hanging.merges(), 1);
}

#[tokio::test]
async fn a_commit_pushed_right_after_an_accepted_merge_means_nothing_was_merged() {
    let fixture = Fixture::new().await;
    let (task, head, _) = fixture.opened().await;
    fixture.gitlab.script().on_merge = OnMerge::AcceptAndMove;

    let outcome = fixture.press(task, MERGE_OPTION_ID).await;

    let MergeOutcome::Refused { reason } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        reason.starts_with("Nothing was merged.")
            && reason.contains(&format!("moved from commit {}", &head[..12])),
        "{reason}"
    );
    assert_eq!(fixture.merges(), 1);
}

#[tokio::test]
async fn a_commit_pushed_by_someone_else_is_never_merged() {
    let fixture = Fixture::new().await;
    let (task, head, _) = fixture.opened().await;
    let (card, _) = fixture.card(task).await;
    fixture
        .store
        .writer()
        .answer_decision(card.id, MERGE_OPTION_ID, None)
        .await
        .unwrap();
    fixture.gitlab.set("sha", json!("e".repeat(40)));
    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();
    let MergeOutcome::Refused { reason } = outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        reason.contains(&format!("moved from commit {}", &head[..12])),
        "{reason}"
    );
    assert_eq!(fixture.merges(), 0);
}

#[tokio::test]
async fn a_missing_connection_is_told_with_the_way_to_fix_it() {
    let fixture = Fixture::new().await;
    let (task, _, head) = fixture.finished_task().await;
    let open = async |forge: &Forge| forge.open_pr(task, &head).await.unwrap_err();
    let origins = [
        (
            "https://gitlab.com/acme/demo.git",
            "no access token for gitlab.com",
        ),
        (
            "git@code.example.test:acme/demo.git",
            "is on code.example.test, which crewdeck does not know",
        ),
        (
            "git@ssh.gitlab.example.test:acme/demo.git",
            "an SSH origin must use the same host name as the server's web address",
        ),
        (
            "http://gitlab.example.test/acme/demo.git",
            "is on http://gitlab.example.test, which crewdeck does not know",
        ),
        (
            "http://gitlab.example.test:9000/acme/demo.git",
            "the origin must use https or SSH",
        ),
        (
            "http://gitlab.com/acme/demo.git",
            "`git remote set-url origin` changes it",
        ),
    ];
    let saved = "gitlab.example.test".to_owned();
    let saved_key = KeyLink {
        service: "GitLab".to_owned(),
        name: saved.clone(),
    };
    fixture
        .store
        .writer()
        .save_code_host(CodeHostKind::GitLab, saved, saved_key)
        .await
        .unwrap();
    for (origin, expected) in origins {
        git(&fixture.repo, &["remote", "set-url", "origin", origin]);
        let error = open(&fixture.forge).await.to_string();
        assert!(error.contains(expected), "{error}");
        assert!(error.contains("Settings > Code hosts"), "{error}");
    }
    let origin = fixture.gitlab.origin();
    git(&fixture.repo, &["remote", "set-url", "origin", &origin]);

    let address = &fixture.gitlab.address;
    let link = KeyLink {
        service: "GitLab".to_owned(),
        name: address.clone(),
    };
    let refusals = [
        (
            KeyRefusal::Missing(link.clone()),
            format!(
                "the key {address} for GitLab is missing; add it again in Settings > Code hosts > Replace token or with crewdeck-cli code-host add"
            ),
        ),
        (
            KeyRefusal::ValueMissing(link.clone()),
            format!(
                "the key {address} for GitLab is missing from this computer's key store; add it again in Settings > Code hosts > Replace token or with crewdeck-cli code-host add"
            ),
        ),
        (
            KeyRefusal::Unreadable {
                link,
                reason: "the key store is locked".to_owned(),
            },
            format!(
                "the key {address} for GitLab could not be read: the key store is locked; if this does not pass, add it again in Settings > Code hosts > Replace token or with crewdeck-cli code-host add"
            ),
        ),
    ];
    for (refusal, expected) in refusals {
        let keys = Keys::new(Arc::new(NoKey(refusal)));
        let without_key = forge(&fixture.store, &fixture.worktrees, &keys);
        assert_eq!(open(&without_key).await.to_string(), expected);
    }
    let pushed = git(
        &fixture.repo,
        &["ls-remote", "--heads", "origin", "crewdeck/*"],
    );
    assert_eq!(pushed, "", "nothing is pushed without a token");

    fixture.gitlab.script().refuse_all = Some((401, json!({"message": "401 Unauthorized"})));
    let error = open(&fixture.forge).await;
    assert!(matches!(error, Error::TokenRefused { .. }), "{error}");
    fixture.gitlab.script().refuse_all = Some((302, json!({})));
    let error = open(&fixture.forge).await;
    assert!(matches!(error, Error::Redirected { .. }), "{error}");
    fixture.gitlab.script().refuse_all = None;
    assert!(
        fixture
            .gitlab
            .calls(&Method::POST, "/merge_requests")
            .is_empty()
    );
}

#[tokio::test]
async fn an_open_card_keeps_its_words_after_the_server_was_removed() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    let id = fixture.store.reader().unwrap().code_hosts().unwrap()[0].id;
    fixture.store.writer().delete_code_host(id).await.unwrap();
    let (card, problem) = fixture.card(task).await;
    let problem = problem.unwrap();
    assert!(
        problem.contains("no access token for 127.0.0.1"),
        "{problem}"
    );
    assert!(card.body_html.contains("Merge request !7"));
    assert_eq!(fixture.need(task), Some(PullRequestNeed::Attention));
}

#[tokio::test]
async fn the_token_never_reaches_an_error_a_card_or_the_task_record() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    fixture.gitlab.script().refuse_all =
        Some((500, json!({"message": format!("bad token {TOKEN}")})));
    let (card, problem) = fixture.card(task).await;
    let problem = problem.unwrap();
    assert!(problem.contains("HTTP 500"), "{problem}");
    let events = fixture.store.reader().unwrap().events(task).unwrap();
    let record = serde_json::to_string(&events).unwrap();
    for text in [&problem, &card.body_html, &record] {
        assert!(!text.contains(TOKEN), "{text}");
    }
}

#[tokio::test]
async fn a_token_is_checked_before_it_is_saved() {
    use crewdeck_types::{CodeHostKind, SecretText};
    let gitlab = FakeGitLab::start(PathBuf::new()).await;
    let check = async |token: &str| {
        let token = SecretText::new(token.to_owned());
        crewdeck_forge::check_code_host_token(CodeHostKind::GitLab, &gitlab.address, &token).await
    };
    check(TOKEN).await.unwrap();
    for wrong in ["wrong", "two\nlines"] {
        let error = check(wrong).await.unwrap_err();
        assert!(matches!(error, Error::TokenRefused { .. }), "{error}");
    }
}

#[tokio::test]
async fn a_ready_merge_request_that_is_behind_its_target_allows_a_shared_card() {
    let fixture = Fixture::new().await;
    let (task, _, _) = fixture.opened().await;
    fixture.card(task).await;
    fixture
        .gitlab
        .script()
        .project
        .as_object_mut()
        .unwrap()
        .remove("merge_method");
    let reader = fixture.store.reader().unwrap();
    let project = reader.projects().unwrap().remove(0);
    let offers =
        [offered_merge(&reader.events(task).unwrap(), &reader.cards(task).unwrap()).unwrap()];
    let keeps_apart = async |target: &str| {
        fixture
            .forge
            .keeps_apart(&project, &offers, target)
            .await
            .unwrap()
    };

    let current = keeps_apart(&git(&fixture.repo, &["rev-parse", "main"])).await;
    assert!(
        current
            .unwrap()
            .contains("crewdeck does not know whether GitLab merges a merge request into main")
    );

    let moved = commit(&fixture.repo, "moved.txt", "moved\n");
    git(&fixture.repo, &["push", "-q", "origin", "main"]);
    assert_eq!(keeps_apart(&moved).await, None);
}

#[tokio::test]
async fn one_task_opens_a_draft_and_a_ready_merge_request_on_gitlab() {
    let fixture = Fixture::new().await;
    fs::create_dir_all(fixture.repo.join(".gitlab/merge_request_templates")).unwrap();
    commit(
        &fixture.repo,
        ".gitlab/merge_request_templates/Default.md",
        "## Checklist\n",
    );
    git(
        &fixture.repo,
        &["push", "-q", "origin", "main", "main:test/integration"],
    );
    let (task, _, head) = fixture.finished_task().await;
    let mut asked = FirstPullRequest {
        draft: true,
        label: Some("bug".to_owned()),
        assignee: None,
    };
    for unknown in ["nobody", "@me"] {
        asked.assignee = Some(unknown.to_owned());
        let error = fixture.forge.open_first_pr(task, &head, &asked).await;
        assert!(matches!(error, Err(Error::AssigneeUnknown { .. })));
    }
    asked.assignee = Some("mona".to_owned());

    let first = fixture.forge.open_first_pr(task, &head, &asked).await;
    let first = first.unwrap();
    let ready = SecondCommit {
        target: head.clone(),
        head: head.clone(),
        made: SecondCommitMade::TaskBranch,
    };
    let second = fixture
        .forge
        .open_second_pr(task, "test/integration", &head, &ready)
        .await
        .unwrap();

    assert_eq!((first.number, first.readiness.draft), (7, true));
    assert_eq!((second.number, second.readiness.draft), (8, false));
    let created = fixture.gitlab.calls(&Method::POST, "/merge_requests");
    assert_eq!(created.len(), 2);
    assert_eq!(created[0].body["title"], "Draft: Fix the bug");
    assert_eq!(created[0].body["labels"], "bug");
    assert_eq!(created[0].body["assignee_id"], 12);
    let text = created[0].body["description"].as_str().unwrap();
    assert!(text.starts_with("## Checklist"), "{text}");
    assert_eq!(created[1].body["title"], "Fix the bug");
    assert_eq!(created[1].body["target_branch"], "test/integration");
    assert_eq!(created[1].body.get("labels"), None);
    let text = created[1].body["description"].as_str().unwrap();
    assert!(
        text.contains("This merge request brings the same change as"),
        "{text}"
    );

    let first = fixture.forge.mark_first_pr_ready(task).await.unwrap();
    assert!(!first.readiness.draft);
    assert_eq!(first.title, "Fix the bug");

    let tree = format!("{head}^{{tree}}");
    let own = git(
        &fixture.repo,
        &["commit-tree", "-p", "main", "-m", "own change", &tree],
    );
    let on_own_branch = SecondCommit {
        head: own.clone(),
        made: SecondCommitMade::OwnChange,
        ..ready
    };
    let moved = fixture
        .forge
        .open_second_pr(task, "test/integration", &head, &on_own_branch)
        .await
        .unwrap();
    assert_eq!((moved.number, moved.head), (9, own));
    let states = [0, 1, 2].map(|at| fixture.gitlab.script().requests[at]["state"].clone());
    assert_eq!(states, ["opened", "closed", "opened"]);
    assert_eq!(fixture.merges(), 0);
}

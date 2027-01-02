#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_forge::{
    CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID, Ending, EndingKind, Error, FINISH_OPTION_ID, Forge,
    GH_SIGN_IN_COMMAND, HostWords, MERGE_OPTION_ID, MergeCardOutcome, MergeOutcome, PullRequest,
    PullRequestState,
};
use crewdeck_git::Git;
use crewdeck_store::{ExitGuard, Leaving, NewAgentSession, StaysHere, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardId, CardShape, CareLevel, CheckResult, CommitIntoTarget,
    ManualClock, ReviewRequest, ReviewVerdict, SessionRole, Task, TaskEventKind, TaskId,
};
use serde_json::{Value, json};
use support::install_fake_gh;
use tempfile::TempDir;

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
}

#[path = "forge/moving.rs"]
mod moving;
#[path = "forge/two_targets.rs"]
mod two_targets;

const ORIGIN: &str = "https://github.com/acme/demo.git";
const PR_URL: &str = "https://github.com/acme/demo/pull/1";

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    remote: PathBuf,
    worktrees: PathBuf,
    state_path: PathBuf,
    log_path: PathBuf,
    search_path: OsString,
    store: Arc<Store>,
    forge: Forge,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let remote = temp.path().join("remote.git");
        let worktrees = temp.path().join("worktrees");
        fs::create_dir(&repo).unwrap();
        git(
            temp.path(),
            &argv!["init", "-q", "-b", "main", repo.clone()],
        );
        git(temp.path(), &argv!["init", "-q", "--bare", remote.clone()]);
        git(&repo, &argv!["config", "user.name", "crewdeck test"]);
        git(
            &repo,
            &argv!["config", "user.email", "crewdeck@example.test"],
        );
        git(&repo, &argv!["config", "core.autocrlf", "false"]);
        fs::write(repo.join("initial.txt"), "initial\n").unwrap();
        git(&repo, &argv!["add", "initial.txt"]);
        git(&repo, &argv!["commit", "-q", "-m", "initial"]);
        git(&repo, &argv!["remote", "add", "origin", ORIGIN]);
        git(
            &repo,
            &argv![
                "config",
                format!("url.{}.insteadOf", remote.display()),
                ORIGIN
            ],
        );
        git(&repo, &argv!["push", "-q", "-u", "origin", "main"]);

        let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).unwrap());
        let gh_dir = temp.path().join("fake gh bin");
        let state_path = temp.path().join("fake-gh-state.json");
        let log_path = temp.path().join("fake-gh-log.jsonl");
        fs::create_dir(&gh_dir).unwrap();
        fs::write(
            &state_path,
            serde_json::to_string_pretty(&json!({
                "remote": remote
            }))
            .unwrap(),
        )
        .unwrap();
        install_fake_gh(&gh_dir, &state_path, &log_path);
        let mut paths = vec![gh_dir];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        let search_path = std::env::join_paths(paths).unwrap();
        let forge = Forge::new(Arc::clone(&store), worktrees.clone())
            .with_gh_search_path(search_path.clone())
            .with_read_delay(Duration::from_millis(1));
        Self {
            _temp: temp,
            repo,
            remote,
            worktrees,
            state_path,
            log_path,
            search_path,
            store,
            forge,
        }
    }

    fn use_store(&mut self, store: Arc<Store>) {
        self.store = Arc::clone(&store);
        self.forge = Forge::new(store, self.worktrees.clone())
            .with_gh_search_path(self.search_path.clone())
            .with_read_delay(Duration::from_millis(1));
    }

    async fn task(&self) -> Task {
        let writer = self.store.writer();
        let project = writer
            .create_project("demo", self.repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        writer
            .set_project_care(project.id, CareLevel::Quick)
            .await
            .unwrap();
        writer
            .create_task(project.id, "Fix the bug", "task brief")
            .await
            .unwrap()
    }

    async fn task_with_worktree(&self) -> (Task, crewdeck_git::TaskWorktree, String) {
        let task = self.task().await;
        let git_repo = Git::new(self.repo.clone(), self.worktrees.clone());
        let worktree = git_repo.create_worktree(task.id, "main").await.unwrap();
        write_file(&worktree.path, "feature.txt", "feature\n");
        git(&worktree.path, &argv!["add", "feature.txt"]);
        git(&worktree.path, &argv!["commit", "-q", "-m", "feature"]);
        let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
        (task, worktree, head)
    }

    async fn open_pr(&self) -> (Task, String, PullRequest) {
        let (task, _, head) = self.task_with_worktree().await;
        let pr = self.forge.open_pr(task.id, &head).await.unwrap();
        (task, head, pr)
    }

    async fn card(&self, task: TaskId) -> Card {
        self.waiting(task).await.0
    }

    async fn waiting(&self, task: TaskId) -> (Card, Option<String>) {
        let outcome = self.forge.merge_card(task, None).await.unwrap();
        let MergeCardOutcome::Waiting { card, problem, .. } = outcome else {
            panic!("expected a waiting merge card, got {outcome:?}");
        };
        (card, problem)
    }

    async fn answer(&self, card: CardId, option: &str) {
        self.store
            .writer()
            .answer_decision(card, option, None)
            .await
            .unwrap();
    }

    async fn press(&self, card: CardId, option: &str) -> MergeOutcome {
        self.answer(card, option).await;
        self.forge.merge_answered(card).await.unwrap()
    }

    async fn notified_after_checks(&self, task: TaskId, checks: Vec<Value>) -> usize {
        self.set_fake_checks(checks);
        self.forge.refresh(task).await.unwrap();
        self.take_notified().await
    }

    async fn take_notified(&self) -> usize {
        self.store
            .writer()
            .take_unnoticed_cards()
            .await
            .unwrap()
            .len()
    }

    fn reopen_store(&mut self) {
        let path = self.state_path.with_file_name("crewdeck.db");
        self.use_store(Arc::new(Store::open(path).unwrap()));
    }

    fn events(&self, task: TaskId) -> Vec<TaskEventKind> {
        self.store
            .reader()
            .unwrap()
            .events(task)
            .unwrap()
            .into_iter()
            .map(|event| event.kind)
            .collect()
    }

    fn count(&self, task: TaskId, matches: impl Fn(&TaskEventKind) -> bool) -> usize {
        self.events(task)
            .iter()
            .filter(|kind| matches(kind))
            .count()
    }

    fn merges_sent(&self) -> usize {
        self.gh_commands_named("merge").len()
    }

    fn set(&self, field: &str, value: Value) {
        let mut state = self.state();
        state[field] = value;
        self.write_state(&state);
    }

    fn set_pr(&self, field: &str, value: Value) {
        self.update_fake_pr(|pr| {
            pr.insert(field.to_owned(), value);
        });
    }

    fn move_pr_to(&self, head: &str) {
        self.set_pr("pinnedHead", Value::from(true));
        self.set_pr("headRefOid", Value::from(head));
    }

    async fn default_care(&self, task: &Task) {
        self.store
            .writer()
            .set_project_care(task.project_id, CareLevel::Default)
            .await
            .unwrap();
    }

    async fn record_review(&self, task: &Task, head: &str) {
        let writer = self.store.writer();
        writer
            .record_session(
                NewAgentSession {
                    id: AgentSessionId::new(),
                    task_id: task.id,
                    agent: AgentKind::Devin,
                    model: Some("swe".to_owned()),
                    mode: None,
                    acp_session_id: format!("builder-{}", AgentSessionId::new()),
                    worktree_path: None,
                    role: SessionRole::Builder,
                    worker_location: crewdeck_types::WorkerLocation::Local,
                },
                "opening prompt".to_owned(),
            )
            .await
            .unwrap();
        let session_id = AgentSessionId::new();
        let reviewer = writer
            .record_review_session(
                NewAgentSession {
                    id: session_id,
                    task_id: task.id,
                    agent: AgentKind::Devin,
                    model: Some("opus".to_owned()),
                    mode: None,
                    acp_session_id: format!("review-{session_id}"),
                    worktree_path: None,
                    role: SessionRole::Reviewer,
                    worker_location: crewdeck_types::WorkerLocation::Local,
                },
                ReviewRequest {
                    head: head.to_owned(),
                    base: "main".to_owned(),
                    builder_model: Some("swe".to_owned()),
                    reviewer_model: "opus".to_owned(),
                    asked_model: None,
                },
            )
            .await
            .unwrap();
        writer
            .record_review(
                reviewer.id,
                ReviewVerdict::LooksGood,
                "the change looks good".to_owned(),
                Vec::new(),
            )
            .await
            .unwrap();
    }

    fn state(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(&self.state_path).unwrap()).unwrap()
    }

    fn write_state(&self, state: &Value) {
        fs::write(
            &self.state_path,
            serde_json::to_string_pretty(&state).unwrap(),
        )
        .unwrap();
    }

    fn update_fake_pr(&self, update: impl FnOnce(&mut serde_json::Map<String, Value>)) {
        let mut state = self.state();
        let pr = state["prs"][0].as_object_mut().unwrap();
        update(pr);
        self.write_state(&state);
    }

    fn set_fake_checks(&self, checks: Vec<Value>) {
        self.update_fake_pr(|pr| {
            pr.insert("statusCheckRollup".to_owned(), Value::Array(checks));
        });
    }

    fn gh_commands(&self) -> Vec<Vec<String>> {
        let Ok(log) = fs::read_to_string(&self.log_path) else {
            return Vec::new();
        };
        log.lines()
            .map(|line| {
                serde_json::from_str::<Value>(line)
                    .unwrap()
                    .get("args")
                    .unwrap()
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }

    fn gh_commands_named(&self, name: &str) -> Vec<Vec<String>> {
        self.gh_commands()
            .into_iter()
            .filter(|args| args.len() >= 2 && args[0] == "pr" && args[1] == name)
            .collect()
    }

    fn remote_branch_head(&self, branch: &str) -> String {
        let output = git(&self.repo, &argv!["ls-remote", "origin", branch]);
        output.split_whitespace().next().unwrap().to_owned()
    }
}

fn write_file(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn git_command(dir: &Path, args: &[OsString]) -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.current_dir(dir).args(args);
    command
}

fn git(dir: &Path, args: &[OsString]) -> String {
    let output = git_command(dir, args).output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn check_run(name: &str, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "__typename": "CheckRun",
        "name": name,
        "status": status,
        "conclusion": conclusion,
        "detailsUrl": format!("https://github.com/acme/demo/checks/{name}")
    })
}

fn assert_safe_merge_args(args: &[String], head: &str) {
    assert!(args.iter().any(|arg| arg == "--squash"), "{args:?}");
    let pinned = args
        .windows(2)
        .any(|pair| pair[0] == "--match-head-commit" && pair[1] == head);
    assert!(pinned, "{args:?}");
    for forbidden in ["--admin", "--auto", "--force", "--delete-branch"] {
        assert!(!args.iter().any(|arg| arg == forbidden), "{args:?}");
    }
}

fn option_ids(card: &Card) -> Vec<String> {
    let CardShape::Decision { options, .. } = &card.shape else {
        panic!("merge card was not a decision");
    };
    options.iter().map(|option| option.id.clone()).collect()
}

fn is_expired(card: &Card) -> bool {
    matches!(&card.shape, CardShape::Decision { expired_at_ms, .. } if expired_at_ms.is_some())
}

fn refused(outcome: &MergeOutcome) -> &str {
    let MergeOutcome::Refused { reason } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    reason
}

#[tokio::test]
async fn open_pushes_only_the_task_branch_and_records_the_pull_request() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    git(&fixture.repo, &argv!["branch", "private-work"]);
    git(&fixture.repo, &argv!["tag", "private-tag"]);
    let main_before = fixture.remote_branch_head("refs/heads/main");

    let pr = fixture.forge.open_pr(task.id, &head).await.unwrap();

    assert_eq!((pr.number, pr.url.as_str()), (1, PR_URL));
    assert_eq!(
        (pr.head.as_str(), pr.base.as_str()),
        (head.as_str(), "main")
    );
    assert!(pr.is_merge_ready(), "{:?}", pr.readiness_problem());
    let refs = git(
        &fixture.remote,
        &argv!["for-each-ref", "--format=%(refname)"],
    );
    assert_eq!(
        refs.lines().collect::<Vec<_>>(),
        [
            format!("refs/heads/{}", worktree.branch).as_str(),
            "refs/heads/main"
        ]
    );
    assert_eq!(fixture.remote_branch_head("refs/heads/main"), main_before);
    assert!(fixture.events(task.id).iter().any(|kind| matches!(
        kind,
        TaskEventKind::PullRequestOpened { url, head: opened, number: 1, branch }
            if url == PR_URL && opened == &head && branch == &worktree.branch
    )));
}

#[tokio::test]
async fn the_pull_request_text_has_no_home_path_secret_or_command_output() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.task_with_worktree().await;
    let git_repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .expect("home folder");
    let secret = fixture
        .store
        .writer()
        .create_task(
            task.project_id,
            format!("Fix {home}/app with ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "brief naming /home/someone/private",
        )
        .await
        .unwrap();
    let worktree = git_repo.create_worktree(secret.id, "main").await.unwrap();
    write_file(&worktree.path, "other.txt", "other\n");
    git(&worktree.path, &argv!["add", "other.txt"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "other"]);
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    fixture.forge.open_pr(secret.id, &head).await.unwrap();

    let create = fixture.gh_commands_named("create").remove(0);
    let text = create.join(" ");
    assert!(text.contains("Fix [removed] with [removed]"), "{text}");
    assert!(text.contains("1 commit touching 1 file."), "{text}");
    for private in ["ghp_", "private", home.as_str()] {
        assert!(!text.contains(private), "{private} in {text}");
    }
}

#[tokio::test]
async fn open_refuses_unfinished_empty_or_unreviewed_work_before_reaching_github() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;

    let other = "f".repeat(40);
    let error = fixture.forge.open_pr(task.id, &other).await.unwrap_err();
    assert!(
        matches!(
            &error,
            Error::Worktree(crewdeck_git::Error::HeadMoved { expected, actual })
                if expected == &other && actual == &head
        ),
        "{error}"
    );

    write_file(&worktree.path, "notes.txt", "untracked\n");
    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(error.to_string().contains("notes.txt"), "{error}");
    fs::remove_file(worktree.path.join("notes.txt")).unwrap();

    git(&worktree.path, &argv!["reset", "-q", "--hard", "main"]);
    let base = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    let error = fixture.forge.open_pr(task.id, &base).await.unwrap_err();
    assert!(
        matches!(error, Error::NoCommitsAheadOfBase { .. }),
        "{error}"
    );

    assert!(fixture.gh_commands().is_empty());
    assert!(
        git(
            &fixture.repo,
            &argv!["ls-remote", "origin", worktree.branch.clone()]
        )
        .is_empty()
    );
}

#[tokio::test]
async fn open_is_repeatable_and_finds_a_pull_request_whose_creation_answer_was_lost() {
    let fixture = Fixture::new();
    fixture.set("createAnswerLost", Value::from(true));
    let (task, head, pr) = fixture.open_pr().await;
    assert_eq!(pr.url, PR_URL);

    let again = fixture.forge.open_pr(task.id, &head).await.unwrap();

    assert_eq!(again.url, PR_URL);
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
    assert_eq!(
        fixture.count(task.id, |kind| matches!(
            kind,
            TaskEventKind::PullRequestOpened { .. }
        )),
        1
    );
}

#[tokio::test]
async fn new_reviewed_commits_go_to_the_same_pull_request() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let old = fixture.card(task.id).await;
    write_file(&worktree.path, "more.txt", "more\n");
    git(&worktree.path, &argv!["add", "more.txt"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "more"]);
    let next = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    let pr = fixture.forge.open_pr(task.id, &next).await.unwrap();
    let fresh = fixture.card(task.id).await;

    assert_eq!((pr.url.as_str(), pr.head.as_str()), (PR_URL, next.as_str()));
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
    assert_ne!(fresh.id, old.id);
    assert!(fresh.body_html.contains(&next), "{}", fresh.body_html);
    let cards = fixture.store.reader().unwrap().cards(task.id).unwrap();
    assert!(is_expired(
        cards.iter().find(|card| card.id == old.id).unwrap()
    ));
}

#[tokio::test]
async fn open_ignores_a_fork_pull_request_with_the_same_branch_name() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.set(
        "prs",
        json!([{
            "number": 99,
            "url": "https://github.com/acme/demo/pull/99",
            "title": "fork pull request",
            "state": "OPEN",
            "isDraft": false,
            "mergeable": "MERGEABLE",
            "mergeStateStatus": "CLEAN",
            "headRefName": worktree.branch,
            "headRefOid": "0".repeat(40),
            "baseRefName": "main",
            "isCrossRepository": true,
            "statusCheckRollup": []
        }]),
    );

    let pr = fixture.forge.open_pr(task.id, &head).await.unwrap();

    assert_eq!(pr.url, PR_URL);
    assert_eq!(pr.head, head);
}

#[tokio::test]
async fn a_branch_someone_else_changed_is_never_force_pushed() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let foreign = git(
        &fixture.repo,
        &argv!["commit-tree", "-m", "foreign", "-p", "main", "main^{tree}"],
    );
    let reference = format!("refs/heads/{}", worktree.branch);
    git(
        &fixture.repo,
        &argv!["push", "-q", "origin", format!("{foreign}:{reference}")],
    );

    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Worktree(crewdeck_git::Error::TaskBranchDiverged { .. })
        ),
        "{error}"
    );
    assert_eq!(fixture.remote_branch_head(&reference), foreign);
    assert!(fixture.gh_commands_named("create").is_empty());
}

#[tokio::test]
async fn setup_problems_are_plain_typed_errors() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.task_with_worktree().await;
    let empty = tempfile::tempdir().unwrap();
    let error = Forge::new(Arc::clone(&fixture.store), fixture.worktrees.clone())
        .with_gh_search_path(empty.path().as_os_str().to_os_string())
        .open_pr(task.id, &head)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::GhMissing { .. }), "{error}");
    assert!(
        error.to_string().contains("https://cli.github.com"),
        "{error}"
    );

    fixture.set(
        "authError",
        Value::from("To get started with GitHub CLI, please run:  gh auth login"),
    );
    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(matches!(error, Error::NotSignedIn { .. }), "{error}");
    assert!(error.to_string().contains(GH_SIGN_IN_COMMAND), "{error}");
    fixture.set("authError", Value::Null);

    git(
        &fixture.remote,
        &argv!["symbolic-ref", "HEAD", "refs/heads/other"],
    );
    git(
        &fixture.repo,
        &argv!["push", "-q", "origin", "main:other", ":main"],
    );
    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(
        matches!(
            &error,
            Error::Worktree(crewdeck_git::Error::BaseNotOnOrigin { base }) if base == "main"
        ),
        "{error}"
    );

    git(
        &fixture.repo,
        &argv!["remote", "set-url", "origin", fixture.remote.clone()],
    );
    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(matches!(error, Error::NoGitHubOrigin { .. }), "{error}");
    assert!(fixture.gh_commands_named("create").is_empty());
}

#[tokio::test]
async fn gh_failures_are_told_apart() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.task_with_worktree().await;
    for (message, expected) in [
        (
            "error connecting to api.github.com\ncheck your internet connection",
            "could not be reached",
        ),
        (
            "HTTP 403: API rate limit exceeded for user ID 1.",
            "rate limit",
        ),
        ("HTTP 403: Resource not accessible", "not allowed"),
        ("GraphQL: something odd (createPullRequest)", "failed"),
    ] {
        fixture.set("fail", json!({ "pr create": message }));
        let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
        assert!(error.to_string().contains(expected), "{message}: {error}");
    }
}

#[tokio::test]
async fn a_ready_card_shows_address_target_checks_and_the_exact_commit() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run(
        "build <fast>",
        "COMPLETED",
        Some("SUCCESS"),
    )]);

    let (card, problem) = fixture.waiting(task.id).await;

    assert_eq!(problem, None);
    assert_eq!(card.title, "Merge \"Fix the bug\"?");
    assert_eq!(option_ids(&card), [MERGE_OPTION_ID, DISCARD_OPTION_ID]);
    for shown in [
        PR_URL,
        "<code>main</code>",
        "build &lt;fast&gt;: passed",
        head.as_str(),
        "The pull request and its branch stay on GitHub",
        "pull to get the merged work",
    ] {
        assert!(
            card.body_html.contains(shown),
            "{shown}: {}",
            card.body_html
        );
    }
    assert!(!card.body_html.contains("<fast>"), "{}", card.body_html);
    assert!(!card.body_html.contains("<a "), "{}", card.body_html);
    assert_eq!(fixture.card(task.id).await.id, card.id);
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn merge_is_sent_once_pinned_to_the_shown_commit_and_only_after_the_press() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;

    let error = fixture.forge.merge_answered(card.id).await.unwrap_err();
    assert!(matches!(error, Error::MergeCardUnanswered(id) if id == card.id));
    fixture.forge.refresh(task.id).await.unwrap();
    assert_eq!(fixture.merges_sent(), 0);

    let merged = MergeOutcome::Merged {
        url: PR_URL.to_owned(),
        head: head.clone(),
    };
    assert_eq!(fixture.press(card.id, MERGE_OPTION_ID).await, merged);
    let merges = fixture.gh_commands_named("merge");
    assert_eq!(merges.len(), 1);
    assert_safe_merge_args(&merges[0], &head);

    assert_eq!(fixture.forge.merge_answered(card.id).await.unwrap(), merged);
    assert_eq!(fixture.merges_sent(), 1);
    assert_eq!(
        fixture.count(task.id, |kind| matches!(
            kind,
            TaskEventKind::PullRequestMerged { .. }
        )),
        1
    );
    let events = fixture.events(task.id);
    let sent = events
        .iter()
        .position(|kind| matches!(kind, TaskEventKind::PullRequestMergeSent { .. }));
    let done = events
        .iter()
        .position(|kind| matches!(kind, TaskEventKind::PullRequestMerged { .. }));
    assert!(sent.is_some() && sent < done, "{events:?}");
}

#[tokio::test]
async fn check_again_and_discard_never_send_a_merge() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_pr("isDraft", Value::from(true));
    let card = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&card),
        [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]
    );
    fixture.set_pr("isDraft", Value::from(false));

    assert_eq!(
        fixture.press(card.id, CHECK_AGAIN_OPTION_ID).await,
        MergeOutcome::CheckedAgain
    );
    let ready = fixture.card(task.id).await;
    assert_eq!(option_ids(&ready)[0], MERGE_OPTION_ID);
    assert_eq!(
        fixture.press(ready.id, DISCARD_OPTION_ID).await,
        MergeOutcome::Discard {
            url: PR_URL.to_owned()
        }
    );
    assert_eq!(fixture.merges_sent(), 0);
    assert_eq!(fixture.state()["prs"][0]["state"], "OPEN");
}

#[tokio::test]
async fn anything_that_changed_after_the_card_refuses_the_press_and_shows_a_new_card() {
    let moved = "f".repeat(40);
    let changes = [
        (
            "headRefOid",
            Value::from(moved.clone()),
            "moved from commit",
        ),
        (
            "baseRefName",
            Value::from("release"),
            "target branch is now",
        ),
        (
            "statusCheckRollup",
            json!([check_run("test", "COMPLETED", Some("FAILURE"))]),
            "These checks failed: test",
        ),
        (
            "statusCheckRollup",
            json!([check_run("another", "COMPLETED", Some("SUCCESS"))]),
            "checks changed",
        ),
    ];
    for (field, value, expected) in changes {
        let fixture = Fixture::new();
        let (task, _, _) = fixture.open_pr().await;
        let card = fixture.card(task.id).await;
        fixture.set_pr("pinnedHead", Value::from(true));
        fixture.set_pr(field, value);

        let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

        assert!(refused(&outcome).contains(expected), "{outcome:?}");
        assert!(refused(&outcome).contains("Nothing was merged"));
        assert_eq!(fixture.merges_sent(), 0, "{expected}");
        let fresh = fixture.card(task.id).await;
        assert_ne!(fresh.id, card.id, "{expected}");
        assert_eq!(
            fixture.forge.merge_answered(card.id).await.unwrap(),
            outcome,
            "a replay gives the same refusal"
        );
        assert_eq!(fixture.card(task.id).await.id, fresh.id);
        assert_eq!(fixture.merges_sent(), 0, "{expected}");
    }
}

impl Fixture {
    async fn pass_checks(&self, task: &Task, head: &str) {
        let change = CommitIntoTarget {
            project_id: task.project_id,
            base: "main".to_owned(),
            base_head: self.remote_branch_head("refs/heads/main"),
            head: head.to_owned(),
        };
        let writer = self.store.writer();
        writer.start_checks(task.id, change, false).await.unwrap();
        let waiting = self.store.reader().unwrap().next_waiting_check();
        let run = waiting.unwrap().unwrap().id;
        writer.begin_check_run(run).await.unwrap();
        writer
            .end_check_run(run, CheckResult::Passed, String::new())
            .await
            .unwrap();
    }

    fn move_target_on_origin(&self) {
        git(
            &self.repo,
            &argv!["commit", "-q", "--allow-empty", "-m", "other work"],
        );
        git(&self.repo, &argv!["push", "-q", "origin", "main"]);
    }
}

#[tokio::test]
async fn merge_is_neither_offered_nor_sent_on_checks_for_an_older_target() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let command = "git --version".parse().unwrap();
    let writer = fixture.store.writer();
    writer
        .add_project_check(task.project_id, command, 30)
        .await
        .unwrap();
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("SUCCESS"))]);
    fixture.pass_checks(&task, &head).await;
    let offered = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&offered),
        [MERGE_OPTION_ID, DISCARD_OPTION_ID],
        "{}",
        offered.body_html
    );

    fixture.move_target_on_origin();
    let outcome = fixture.press(offered.id, MERGE_OPTION_ID).await;
    let reason = refused(&outcome);
    assert!(
        reason.contains("git --version") && reason.contains("has not run"),
        "{reason}"
    );
    assert_eq!(fixture.merges_sent(), 0);
    let held = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&held),
        [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]
    );

    fixture.pass_checks(&task, &head).await;
    let offered = fixture.card(task.id).await;
    assert_eq!(option_ids(&offered), [MERGE_OPTION_ID, DISCARD_OPTION_ID]);
    fixture.move_target_on_origin();
    fixture.forge.refresh(task.id).await.unwrap();
    let held = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&held),
        [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]
    );

    fixture.pass_checks(&task, &head).await;
    git(
        &fixture.repo,
        &argv!["push", "-q", "origin", "main:refs/heads/release"],
    );
    fixture.set_pr("baseRefName", Value::from("release"));
    let held = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&held),
        [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID],
        "a result for main does not count for release"
    );
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn a_target_that_cannot_be_read_offers_no_merge() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let command = "git --version".parse().unwrap();
    let writer = fixture.store.writer();
    writer
        .add_project_check(task.project_id, command, 30)
        .await
        .unwrap();
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("SUCCESS"))]);
    fixture.pass_checks(&task, &head).await;
    let offered = fixture.card(task.id).await;
    let away = fixture.remote.with_file_name("away.git");
    fs::rename(&fixture.remote, &away).unwrap();

    let outcome = fixture.press(offered.id, MERGE_OPTION_ID).await;
    let reason = refused(&outcome);
    assert!(reason.starts_with("Nothing was merged."), "{reason}");
    assert_eq!(fixture.merges_sent(), 0);
    let held = fixture.card(task.id).await;
    assert_eq!(
        option_ids(&held),
        [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]
    );
}

fn posted_changes(events: &[TaskEventKind]) -> Vec<(Option<String>, String)> {
    events
        .iter()
        .filter_map(|kind| match kind {
            TaskEventKind::PullRequestMergeCardPosted {
                base_head, head, ..
            } => Some((base_head.clone(), head.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_card_records_the_change_that_merge_would_merge() {
    let fixture = Fixture::new();
    let start = git(&fixture.repo, &argv!["rev-parse", "main"]);
    let (task, head, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;

    write_file(&fixture.repo, "elsewhere.txt", "other work\n");
    git(&fixture.repo, &argv!["add", "elsewhere.txt"]);
    git(&fixture.repo, &argv!["commit", "-q", "-m", "other work"]);
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    git(
        &fixture.repo,
        &argv![
            "fetch",
            "-q",
            "origin",
            "+refs/heads/main:refs/crewdeck/origin/main"
        ],
    );
    fixture.forge.refresh(task.id).await.unwrap();
    assert_eq!(fixture.card(task.id).await.id, card.id);

    let unknown = "e".repeat(40);
    fixture.move_pr_to(&unknown);
    fixture.forge.refresh(task.id).await.unwrap();
    fixture.set_pr("state", Value::from("CLOSED"));
    fixture.forge.refresh(task.id).await.unwrap();

    let changes = posted_changes(&fixture.events(task.id));
    assert_eq!(changes[..2], [(Some(start), head), (None, unknown)]);
    assert_eq!(changes[2].0, None);
    assert_eq!(changes.len(), 3);
}

#[tokio::test]
async fn an_open_card_is_replaced_when_github_changes_and_kept_when_it_does_not() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;

    fixture.forge.refresh(task.id).await.unwrap();
    assert_eq!(fixture.card(task.id).await.id, card.id);

    fixture.move_pr_to(&"e".repeat(40));
    let outcome = fixture.forge.refresh(task.id).await.unwrap();
    let Some(MergeCardOutcome::Waiting {
        card: fresh,
        problem: Some(problem),
        ..
    }) = outcome
    else {
        panic!("expected a replaced card, got {outcome:?}");
    };
    assert!(problem.contains("did not come from this task's reviewed work"));
    assert_eq!(option_ids(&fresh)[0], CHECK_AGAIN_OPTION_ID);
    let reader = fixture.store.reader().unwrap();
    let open = reader.open_decisions(task.id).unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, fresh.id);
}

#[tokio::test]
async fn a_commit_without_a_review_is_never_offered_for_merge_in_default_care() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    fixture.default_care(&task).await;
    let (card, problem) = fixture.waiting(task.id).await;
    assert!(problem.unwrap().contains("no matching review"));
    assert_eq!(option_ids(&card)[0], CHECK_AGAIN_OPTION_ID);

    fixture.record_review(&task, &head).await;
    let reviewed = fixture.card(task.id).await;

    assert_eq!(option_ids(&reviewed)[0], MERGE_OPTION_ID);
    assert!(
        reviewed.body_html.starts_with("<p>Review: looks good"),
        "{}",
        reviewed.body_html
    );
}

#[tokio::test]
async fn a_local_commit_made_after_the_card_refuses_the_press() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let card = fixture.card(task.id).await;
    git(
        &worktree.path,
        &argv!["commit", "-q", "--allow-empty", "-m", "late"],
    );

    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

    assert!(
        refused(&outcome).contains("not in the pull request"),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn each_github_state_that_blocks_a_merge_is_named_and_offers_no_merge() {
    let cases = [
        ("isDraft", Value::from(true), "is a draft"),
        (
            "mergeable",
            Value::from("CONFLICTING"),
            "conflicts with main",
        ),
        (
            "mergeStateStatus",
            Value::from("BEHIND"),
            "brought up to date",
        ),
        (
            "mergeStateStatus",
            Value::from("BLOCKED"),
            "rules on GitHub block",
        ),
        ("mergeable", Value::from("UNKNOWN"), "still working out"),
        (
            "statusCheckRollup",
            json!([check_run("test", "IN_PROGRESS", None)]),
            "still running: test",
        ),
        (
            "statusCheckRollup",
            json!([{ "__typename": "StatusContext", "context": "ci/win", "state": "ERROR" }]),
            "These checks failed: ci/win",
        ),
        (
            "statusCheckRollup",
            json!([{ "__typename": "Other", "name": "mystery" }]),
            "does not say if these checks passed: mystery",
        ),
        (
            "reviewDecision",
            Value::from("REVIEW_REQUIRED"),
            "approving review",
        ),
        (
            "reviewDecision",
            Value::from("CHANGES_REQUESTED"),
            "asked for changes",
        ),
        (
            "isMergeQueueEnabled",
            Value::from(true),
            "uses a merge queue",
        ),
        (
            "isInMergeQueue",
            Value::from(true),
            "merge this pull request by itself",
        ),
        (
            "autoMergeRequest",
            json!({ "enabledAt": "2026-01-01T00:00:00Z" }),
            "merge this pull request by itself",
        ),
        (
            "viewerPermission",
            Value::from("READ"),
            "not allowed to merge",
        ),
        (
            "squashMergeAllowed",
            Value::from(false),
            "does not allow squash",
        ),
    ];
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let clean = fixture.state();
    for (field, value, expected) in cases {
        fixture.write_state(&clean);
        fixture.set_pr(field, value);
        let (card, problem) = fixture.waiting(task.id).await;
        let problem = problem.unwrap_or_default();
        assert!(problem.contains(expected), "{field}: {problem}");
        assert_eq!(
            option_ids(&card),
            [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID],
            "{field}"
        );
        assert!(card.body_html.contains(PR_URL), "{field}");
    }
    assert_eq!(fixture.merges_sent(), 0);
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
}

#[tokio::test]
async fn only_a_cancelled_run_with_a_newer_run_is_left_out() {
    let run = |workflow: &str, status: &str, conclusion: Option<&str>, started: &str| {
        let mut check = check_run("build", status, conclusion);
        check["workflowName"] = Value::from(workflow);
        check["startedAt"] = Value::from(started);
        check
    };
    let early = "2026-01-01T10:00:00Z";
    let late = "2026-01-01T10:05:00Z";
    let not_started = "0001-01-01T00:00:00Z";
    let done = |conclusion, started| run("CI", "COMPLETED", Some(conclusion), started);
    let cases = [
        (
            vec![done("CANCELLED", early), done("SUCCESS", late)],
            None,
            vec!["build: passed"],
        ),
        (
            vec![done("SUCCESS", late), done("FAILURE", early)],
            Some("These checks failed: build"),
            vec!["build: failed", "build: passed"],
        ),
        (
            vec![run("CI", "IN_PROGRESS", None, early), done("SUCCESS", late)],
            Some("still running: build"),
            vec!["build: passed", "build: pending"],
        ),
        (
            vec![done("SUCCESS", early), done("CANCELLED", late)],
            Some("These checks failed: build"),
            vec!["build: failed", "build: passed"],
        ),
        (
            vec![done("SUCCESS", early), done("FAILURE", late)],
            Some("These checks failed: build"),
            vec!["build: failed", "build: passed"],
        ),
        (
            vec![
                done("SUCCESS", early),
                run("CI", "QUEUED", None, not_started),
            ],
            Some("still running: build"),
            vec!["build: passed", "build: pending"],
        ),
        (
            vec![
                run("Nightly", "COMPLETED", Some("FAILURE"), early),
                done("SUCCESS", late),
            ],
            Some("These checks failed: build"),
            vec!["build: failed", "build: passed"],
        ),
    ];
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    for (checks, expected, lines) in cases {
        fixture.set_fake_checks(checks);
        let (card, problem) = fixture.waiting(task.id).await;
        match expected {
            None => assert_eq!(problem, None),
            Some(expected) => assert!(problem.unwrap().contains(expected), "{expected}"),
        }
        let shown = card.body_html.matches("<li>").count();
        assert_eq!(shown, lines.len(), "{}", card.body_html);
        for line in lines {
            assert!(card.body_html.contains(line), "{line}: {}", card.body_html);
        }
    }
}

#[tokio::test]
async fn a_pull_request_merged_by_someone_else_finishes_the_task_without_a_merge() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    fixture.card(task.id).await;
    fixture.set_pr("state", Value::from("MERGED"));

    let outcome = fixture.forge.refresh(task.id).await.unwrap();

    assert_eq!(
        outcome,
        Some(MergeCardOutcome::Finish(Ending {
            kind: EndingKind::Merged,
            url: PR_URL.to_owned(),
            head: head.clone(),
            task_head: head,
            pressed: false,
            words: HostWords::GITHUB,
        }))
    );
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn a_merge_of_another_commit_is_not_called_this_tasks_merge() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.move_pr_to(&"d".repeat(40));
    fixture.set_pr("state", Value::from("MERGED"));

    let (card, problem) = fixture.waiting(task.id).await;

    let problem = problem.unwrap();
    assert!(problem.contains("not this task's commit"), "{problem}");
    assert_eq!(option_ids(&card), [FINISH_OPTION_ID]);
    assert_eq!(
        fixture.count(task.id, |kind| matches!(
            kind,
            TaskEventKind::PullRequestMerged { .. }
        )),
        0
    );
}

#[tokio::test]
async fn a_lost_answer_after_a_merge_that_worked_is_read_from_github() {
    for mode in ["mergesButAnswerIsLost", "mergesLate"] {
        let fixture = Fixture::new();
        let (task, _, _) = fixture.open_pr().await;
        let card = fixture.card(task.id).await;
        fixture.set("mergeMode", Value::from(mode));

        let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

        assert!(
            matches!(outcome, MergeOutcome::Merged { .. }),
            "{mode}: {outcome:?}"
        );
        assert_eq!(fixture.merges_sent(), 1, "{mode}");
    }
}

#[tokio::test]
async fn a_merge_that_times_out_is_read_from_github() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;
    fixture.set("mergeMode", Value::from("mergesThenHangs"));
    fixture.answer(card.id, MERGE_OPTION_ID).await;
    let forge = fixture
        .forge
        .clone()
        .with_gh_timeout(Duration::from_secs(3));

    let outcome = forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 1);
}

#[tokio::test]
async fn an_unclear_merge_is_never_sent_again_and_finishes_if_github_shows_it_later() {
    for mode in ["answerIsLost", "acceptsWithoutMerging"] {
        let fixture = Fixture::new();
        let (task, head, _) = fixture.open_pr().await;
        let card = fixture.card(task.id).await;
        fixture.set("mergeMode", Value::from(mode));

        let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

        let MergeOutcome::Unclear { reason } = &outcome else {
            panic!("{mode}: expected an unclear outcome, got {outcome:?}");
        };
        assert!(reason.contains("will not send the merge again"), "{reason}");
        fixture.set("mergeMode", Value::from("merges"));
        let open = fixture.card(task.id).await;
        assert_eq!(option_ids(&open)[0], CHECK_AGAIN_OPTION_ID, "{mode}");
        assert!(open.body_html.contains(PR_URL));
        fixture.forge.merge_answered(card.id).await.unwrap();
        let unsettled = fixture.card(task.id).await;
        assert_eq!(
            fixture.press(unsettled.id, CHECK_AGAIN_OPTION_ID).await,
            MergeOutcome::CheckedAgain
        );
        assert_eq!(
            option_ids(&fixture.card(task.id).await)[0],
            CHECK_AGAIN_OPTION_ID
        );
        assert_eq!(fixture.merges_sent(), 1, "{mode}");

        fixture.set_pr("mergeable", Value::from("CONFLICTING"));
        fixture.forge.refresh(task.id).await.unwrap();
        let conflicting = fixture.card(task.id).await;
        assert!(
            conflicting
                .body_html
                .contains("will not send the merge again"),
            "{mode}: {}",
            conflicting.body_html
        );
        assert_eq!(option_ids(&conflicting)[0], CHECK_AGAIN_OPTION_ID);

        fixture.set_pr("state", Value::from("MERGED"));
        assert_eq!(
            fixture.forge.refresh(task.id).await.unwrap(),
            Some(MergeCardOutcome::Finish(Ending {
                kind: EndingKind::Merged,
                url: PR_URL.to_owned(),
                head: head.clone(),
                task_head: head,
                pressed: false,
                words: HostWords::GITHUB,
            }))
        );
        assert_eq!(fixture.merges_sent(), 1, "{mode}");
    }
}

#[tokio::test]
async fn a_push_right_after_github_accepted_a_merge_means_nothing_was_merged() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;
    fixture.set("mergeMode", Value::from("acceptsAndMoves"));

    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

    let MergeOutcome::Refused { reason } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert!(
        reason.starts_with("Nothing was merged.")
            && reason.contains(&format!("moved from commit {}", &head[..12])),
        "{reason}"
    );
    assert_eq!(fixture.merges_sent(), 1);
}

#[tokio::test]
async fn a_merge_whose_state_cannot_be_read_stays_unclear() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;
    fixture.answer(card.id, MERGE_OPTION_ID).await;
    fixture
        .store
        .writer()
        .record_pull_request_merge_sent(
            task.id,
            card.id,
            PR_URL.to_owned(),
            fixture.state()["prs"][0]["headRefOid"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
        .await
        .unwrap();
    fixture.set(
        "fail",
        json!({ "pr view": "error connecting to api.github.com" }),
    );

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(outcome, MergeOutcome::Unclear { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fixture.merges_sent(),
        0,
        "a stored intent is never sent again"
    );
    let open = fixture.card(task.id).await;
    assert!(open.body_html.contains(PR_URL), "{}", open.body_html);
    assert_eq!(option_ids(&open)[0], CHECK_AGAIN_OPTION_ID);
}

#[tokio::test]
async fn a_definite_refusal_from_github_allows_a_new_card_and_a_new_press() {
    for message in [
        "GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)",
        "GraphQL: Pull Request is not mergeable (mergePullRequest)",
        "GraphQL: At least 1 approving review is required by reviewers with write access. (mergePullRequest)",
        "GraphQL: Required status check \"test\" is in progress. (mergePullRequest)",
        "GraphQL: tester does not have the correct permissions to execute `MergePullRequest` (mergePullRequest)",
        "HTTP 403: Resource not accessible by personal access token",
        "X Pull request acme/demo#1 is not mergeable: the base branch policy prohibits the merge.",
    ] {
        let fixture = Fixture::new();
        let (task, _, _) = fixture.open_pr().await;
        let card = fixture.card(task.id).await;
        fixture.set("fail", json!({ "pr merge": message }));

        let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

        assert!(
            refused(&outcome).contains("GitHub refused the merge"),
            "{outcome:?}"
        );
        fixture.set("fail", json!({}));
        let next = fixture.card(task.id).await;
        assert_ne!(next.id, card.id);
        assert!(matches!(
            fixture.press(next.id, MERGE_OPTION_ID).await,
            MergeOutcome::Merged { .. }
        ));
        assert_eq!(fixture.merges_sent(), 2, "one refused, one merged");
    }
}

#[tokio::test]
async fn an_ambiguous_github_error_is_not_taken_as_a_refusal() {
    for message in [
        "GraphQL: Something went wrong while executing your query (mergePullRequest)",
        "GraphQL: Merge already in progress (mergePullRequest)",
        "GraphQL: Internal server error (mergePullRequest)",
        "GraphQL: Timeout on validation of query (mergePullRequest)",
        "GraphQL: A text nobody has seen before (mergePullRequest)",
        "HTTP 401: Bad credentials",
        "HTTP 403: Forbidden",
        "HTTP 403: API rate limit exceeded",
        "HTTP 405: Method Not Allowed",
        "HTTP 409: Conflict",
        "HTTP 422: Validation Failed",
        "HTTP 500: Internal Server Error",
        "HTTP 502: Bad Gateway",
        "HTTP 504: Gateway Timeout",
        "Post \"https://api.github.com/graphql\": unexpected EOF",
        "not json at all",
        "",
    ] {
        let fixture = Fixture::new();
        let (task, head, _) = fixture.open_pr().await;
        let card = fixture.card(task.id).await;
        fixture.set("fail", json!({ "pr merge": message }));

        let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

        assert!(
            matches!(outcome, MergeOutcome::Unclear { .. }),
            "{message}: {outcome:?}"
        );
        fixture.set("fail", json!({}));
        for _ in 0..2 {
            let open = fixture.card(task.id).await;
            assert_eq!(
                option_ids(&open),
                [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID],
                "{message}"
            );
            fixture.press(open.id, CHECK_AGAIN_OPTION_ID).await;
        }

        fixture.set_pr("state", Value::from("MERGED"));
        let finished = fixture.forge.refresh(task.id).await.unwrap();
        assert!(
            matches!(
                &finished,
                Some(MergeCardOutcome::Finish(ending))
                    if ending.kind == EndingKind::Merged && ending.head == head
            ),
            "{message}: {finished:?}"
        );
        assert_eq!(fixture.merges_sent(), 1, "{message}");
    }
}

#[tokio::test]
async fn an_unreadable_pull_request_shows_the_reason_and_the_address() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let card = fixture.card(task.id).await;
    fixture.set(
        "fail",
        json!({ "pr view": "error connecting to api.github.com" }),
    );

    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

    assert!(
        refused(&outcome).contains("GitHub could not be reached"),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 0);
    let open = fixture.card(task.id).await;
    assert!(open.body_html.contains(PR_URL), "{}", open.body_html);
}

#[tokio::test]
async fn a_failed_check_of_an_older_commit_is_not_shown_for_a_new_commit_that_cannot_be_read() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("FAILURE"))]);
    let old = fixture.card(task.id).await;
    assert!(old.body_html.contains("test: failed"), "{}", old.body_html);
    write_file(&worktree.path, "more.txt", "more\n");
    git(&worktree.path, &argv!["add", "more.txt"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "more"]);
    let next = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    fixture.forge.open_pr(task.id, &next).await.unwrap();
    fixture.set(
        "fail",
        json!({ "pr view": "error connecting to api.github.com" }),
    );

    let fresh = fixture.card(task.id).await;

    assert!(fresh.body_html.contains(&next), "{}", fresh.body_html);
    assert!(
        !fresh.body_html.contains("test: failed"),
        "{}",
        fresh.body_html
    );
}

#[tokio::test]
async fn a_deleted_remote_branch_does_not_lose_the_pull_request() {
    let fixture = Fixture::new();
    let (task, _, pr) = fixture.open_pr().await;
    git(
        &fixture.repo,
        &argv!["push", "-q", "origin", format!(":refs/heads/{}", pr.branch)],
    );
    fixture.set_pr("state", Value::from("CLOSED"));

    let (card, problem) = fixture.waiting(task.id).await;

    assert!(problem.unwrap().contains("closed on GitHub"));
    assert!(card.body_html.contains(PR_URL));
    assert_eq!(
        fixture
            .forge
            .open_pr(task.id, &pr.head)
            .await
            .unwrap()
            .state,
        PullRequestState::Closed
    );
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
}

#[tokio::test]
async fn a_merge_at_the_tasks_own_commit_counts_only_once_that_commit_is_reviewed() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.default_care(&task).await;
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    fixture.card(task.id).await;
    git(
        &worktree.path,
        &argv![
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "pushed by the worker"
        ],
    );
    let next = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    fixture.move_pr_to(&next);
    fixture.set_pr("state", Value::from("MERGED"));

    let (card, problem) = fixture.waiting(task.id).await;
    assert!(problem.unwrap().contains("no matching review"));
    assert_eq!(option_ids(&card), [FINISH_OPTION_ID]);

    fixture.record_review(&task, &next).await;
    let outcome = fixture.forge.refresh(task.id).await.unwrap();

    let Some(MergeCardOutcome::Finish(ending)) = outcome else {
        panic!("expected the task's own merge, got {outcome:?}");
    };
    assert_eq!(ending.kind, EndingKind::Merged);
    assert_eq!((&ending.head, &ending.task_head), (&next, &next));
}

#[tokio::test]
async fn merge_is_offered_without_checks_only_a_minute_after_the_push() {
    let mut fixture = Fixture::new();
    let path = fixture.state_path.with_file_name("clocked.db");
    let clock = ManualClock::new(1_000_000);
    let open = || Arc::new(Store::open_with_clock(&path, Arc::new(clock.clone())).unwrap());
    fixture.use_store(open());
    let (task, head, _) = fixture.open_pr().await;
    fixture.set_fake_checks(Vec::new());

    let (early, problem) = fixture.waiting(task.id).await;
    assert!(problem.unwrap().contains("No checks are reported"));
    assert_eq!(option_ids(&early)[0], CHECK_AGAIN_OPTION_ID);

    clock.advance_to(1_059_999);
    fixture.use_store(open());
    fixture.forge.refresh(task.id).await.unwrap();
    assert_eq!(fixture.card(task.id).await.id, early.id);

    clock.advance_to(1_060_000);
    fixture.use_store(open());
    fixture.forge.refresh(task.id).await.unwrap();
    let ready = fixture.card(task.id).await;
    assert_eq!(option_ids(&ready)[0], MERGE_OPTION_ID);
    assert!(
        ready
            .body_html
            .contains("This repository reported no checks"),
        "{}",
        ready.body_html
    );
    assert_eq!(
        fixture.press(ready.id, MERGE_OPTION_ID).await,
        MergeOutcome::Merged {
            url: PR_URL.to_owned(),
            head
        }
    );
}

fn four_checks(finished: usize) -> Vec<Value> {
    ["build", "lint", "test", "docs"]
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if index < finished {
                check_run(name, "COMPLETED", Some("SUCCESS"))
            } else {
                check_run(name, "IN_PROGRESS", None)
            }
        })
        .collect()
}

#[tokio::test]
async fn four_checks_finishing_one_by_one_notify_once_when_merge_is_offered() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(Vec::new());
    fixture.card(task.id).await;
    assert_eq!(fixture.take_notified().await, 0);

    let mut notified = Vec::new();
    for finished in 0..=4 {
        notified.push(
            fixture
                .notified_after_checks(task.id, four_checks(finished))
                .await,
        );
    }

    assert_eq!(notified, [0, 0, 0, 0, 1]);
    assert_eq!(option_ids(&fixture.card(task.id).await)[0], MERGE_OPTION_ID);
}

#[tokio::test]
async fn a_failed_check_that_is_fixed_notifies_twice() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let failed = |other| {
        vec![
            check_run("build", "COMPLETED", Some("FAILURE")),
            check_run("lint", "COMPLETED", Some(other)),
        ]
    };
    fixture.set_fake_checks(failed("SUCCESS"));
    fixture.card(task.id).await;
    assert_eq!(fixture.take_notified().await, 1);
    let same_need = fixture.notified_after_checks(task.id, failed("FAILURE"));
    assert_eq!(same_need.await, 0);
    let running = fixture.notified_after_checks(task.id, four_checks(1));
    assert_eq!(running.await, 0);
    let fixed = fixture.notified_after_checks(task.id, four_checks(4));
    assert_eq!(fixed.await, 1);
}

#[tokio::test]
async fn a_restart_or_a_passing_wait_does_not_repeat_a_notification() {
    let mut fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(four_checks(4));
    fixture.card(task.id).await;
    assert_eq!(fixture.take_notified().await, 1);

    fixture.reopen_store();
    let waiting = fixture.notified_after_checks(task.id, four_checks(3));
    assert_eq!(waiting.await, 0);
    fixture.reopen_store();
    let offered_again = fixture.notified_after_checks(task.id, four_checks(4));
    assert_eq!(offered_again.await, 0);
    assert_eq!(option_ids(&fixture.card(task.id).await)[0], MERGE_OPTION_ID);
}

#[tokio::test]
async fn a_conflict_a_blocking_review_and_a_closed_pull_request_each_notify_once() {
    for (field, value) in [
        ("mergeable", json!("CONFLICTING")),
        ("reviewDecision", json!("CHANGES_REQUESTED")),
        ("state", json!("CLOSED")),
    ] {
        let fixture = Fixture::new();
        let (task, _, _) = fixture.open_pr().await;
        fixture.set_fake_checks(four_checks(1));
        fixture.card(task.id).await;
        assert_eq!(fixture.take_notified().await, 0, "{field}");
        fixture.set_pr(field, value);
        let blocked = fixture.notified_after_checks(task.id, four_checks(4));
        assert_eq!(blocked.await, 1, "{field}");
        fixture.forge.refresh(task.id).await.unwrap();
        assert_eq!(fixture.take_notified().await, 0, "{field}");
    }
}

fn replace_git_link(fixture: &Fixture, worktree: &Path, marker: &Path) {
    let own = fixture.repo.with_file_name("own.git");
    git(
        &fixture.repo,
        &argv!["clone", "-q", "--bare", fixture.repo.clone(), own.clone()],
    );
    git(&own, &argv!["config", "core.bare", "false"]);
    git(
        &own,
        &argv![
            "config",
            "core.fsmonitor",
            format!("touch {}", shown(marker))
        ],
    );
    fs::write(worktree.join(".git"), format!("gitdir: {}\n", shown(&own))).unwrap();
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[tokio::test]
async fn a_task_folder_with_a_replaced_git_link_stops_every_pull_request_step() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let marker = fixture.repo.with_file_name("ran");
    let link = worktree.path.join(".git");
    let own_link = fs::read(&link).unwrap();
    let expected = "no longer points to its own Git data";

    replace_git_link(&fixture, &worktree.path, &marker);
    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
    assert!(fixture.gh_commands_named("create").is_empty());

    fs::write(&link, &own_link).unwrap();
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let card = fixture.card(task.id).await;
    assert!(option_ids(&card).contains(&MERGE_OPTION_ID.to_owned()));
    fs::write(&link, "gitdir: ../../own.git\n").unwrap();
    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;
    assert!(refused(&outcome).contains(expected), "{outcome:?}");

    fs::write(&link, &own_link).unwrap();
    fixture.forge.refresh(task.id).await.unwrap();
    let card = fixture.card(task.id).await;
    assert!(option_ids(&card).contains(&MERGE_OPTION_ID.to_owned()));
    fs::write(&link, "gitdir: ../../own.git\n").unwrap();
    fixture.forge.refresh(task.id).await.unwrap();
    let (card, _) = fixture.waiting(task.id).await;
    assert!(card.body_html.contains(expected), "{}", card.body_html);
    assert!(!option_ids(&card).contains(&MERGE_OPTION_ID.to_owned()));

    assert_eq!(fixture.merges_sent(), 0);
    assert!(!marker.exists());
}

#[tokio::test]
async fn a_program_in_a_task_folder_keeps_gh_from_starting_and_the_merge_can_be_pressed_again() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let card = fixture.card(task.id).await;
    let started = fixture.gh_commands().len();
    let own = format!("sh '{}/own'", shown(&worktree.path));
    git(&fixture.repo, &argv!["config", "core.sshCommand", own]);

    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;

    let reason = refused(&outcome);
    assert!(
        reason.contains("Nothing was merged") && reason.contains("core.sshcommand"),
        "{reason}"
    );
    assert_eq!(fixture.gh_commands().len(), started);

    git(
        &fixture.repo,
        &argv!["config", "--unset", "core.sshCommand"],
    );
    fixture.forge.refresh(task.id).await.unwrap();
    let card = fixture.card(task.id).await;
    let outcome = fixture.press(card.id, MERGE_OPTION_ID).await;
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 1);
}

#[tokio::test]
async fn a_task_with_a_filter_crewdeck_does_not_run_is_not_pushed_or_offered_for_merge() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let marker = fixture.repo.with_file_name("ran");
    let filter = format!("touch '{}'; cat", shown(&marker));
    let clean = "filter.own.clean";
    git(&fixture.repo, &argv!["config", clean, filter.clone()]);
    let attributes = fixture.repo.join(".git/info/attributes");
    fs::write(&attributes, "feature.txt filter=own\n").unwrap();
    let expected = "Git filter crewdeck will not run";

    let error = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
    assert!(fixture.gh_commands().is_empty());
    let reference = format!("refs/heads/{}", worktree.branch);
    let pushed = git(&fixture.remote, &argv!["for-each-ref", reference]);
    assert_eq!(pushed, "");

    fs::remove_file(&attributes).unwrap();
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    fixture.card(task.id).await;
    fs::write(&attributes, "feature.txt filter=own\n").unwrap();
    fixture.forge.refresh(task.id).await.unwrap();

    let card = fixture.card(task.id).await;
    assert!(card.body_html.contains(expected), "{}", card.body_html);
    assert!(!option_ids(&card).contains(&MERGE_OPTION_ID.to_owned()));
    assert!(!marker.exists());
}

#[tokio::test]
async fn open_runs_no_hook_from_the_task_folder() {
    let fixture = Fixture::new();
    git(&fixture.repo, &argv!["config", "core.hooksPath", "hooks"]);
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let marker = fixture.repo.join("ran");
    write_file(
        &worktree.path,
        "hooks/pre-push",
        &format!("#!/bin/sh\ntouch '{}'\n", shown(&marker)),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            worktree.path.join("hooks/pre-push"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    write_file(&fixture.repo, ".git/info/exclude", "hooks/\n");

    fixture.forge.open_pr(task.id, &head).await.unwrap();

    assert_eq!(fixture.remote_branch_head(&worktree.branch), head);
    assert!(!marker.exists());
}

#[tokio::test]
async fn open_starts_no_program_that_the_project_settings_name_in_a_task_folder() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let marker = fixture.repo.join("ran");
    for program in ["hooks/pre-push", "hooks/post-index-change", "monitor"] {
        let program = format!("own/{program}");
        write_file(
            &worktree.path,
            &program,
            &format!("#!/bin/sh\ntouch '{}'\n", shown(&marker)),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                worktree.path.join(&program),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
    }
    write_file(&fixture.repo, ".git/info/exclude", "own/\n");
    let own = shown(&worktree.path.join("own"));
    let hooks = format!("{own}/hooks");
    let monitor = format!("'{own}/monitor'");
    git(&fixture.repo, &argv!["config", "core.hooksPath", hooks]);
    git(&fixture.repo, &argv!["config", "core.fsmonitor", monitor]);

    fixture.forge.open_pr(task.id, &head).await.unwrap();

    assert!(!marker.exists());
    git(&fixture.repo, &argv!["config", "--unset", "core.hooksPath"]);
    git(&fixture.repo, &argv!["config", "--unset", "core.fsmonitor"]);
    assert_eq!(fixture.remote_branch_head(&worktree.branch), head);
}

#[cfg(unix)]
fn run_with_late_filter(test: &str, folder_variable: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let late = tempfile::tempdir().unwrap();
    let folder = shown(late.path());
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in\nconfig | ls-files) rm -f '{folder}/settings' ;;\n*) cp '{folder}/added' '{folder}/settings' ;;\nesac\nexec '{}' \"$@\"\n",
        shown(&real)
    );
    write_file(late.path(), "tools/git", &script);
    write_file(
        late.path(),
        "added",
        &format!("[filter \"late\"]\n\tclean = \"touch '{folder}/ran'; cat\"\n"),
    );
    let git = late.path().join("tools/git");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let tools = std::iter::once(late.path().join("tools"));
    let path = std::env::join_paths(tools.chain(std::env::split_paths(&path))).unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("PATH", path)
        .env(folder_variable, late.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}{errors}");
    assert!(text.contains("1 passed"), "{text}{errors}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_filter_added_after_the_check_does_not_run_for_a_pull_request() {
    let variable = "CREWDECK_TEST_LATE_FILTER";
    let Some(late) = std::env::var_os(variable).map(PathBuf::from) else {
        run_with_late_filter(
            "a_filter_added_after_the_check_does_not_run_for_a_pull_request",
            variable,
        );
        return;
    };
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let settings = shown(&late.join("settings"));
    git(&fixture.repo, &argv!["config", "include.path", settings]);
    write_file(
        &fixture.repo,
        ".git/info/attributes",
        "feature.txt filter=late\n",
    );
    let ran = late.join("ran");
    let feature = worktree.path.join("feature.txt");
    let look_again = || {
        let file = fs::File::options().write(true).open(&feature).unwrap();
        let earlier = std::time::SystemTime::now() - Duration::from_mins(1);
        file.set_modified(earlier).unwrap();
        fs::remove_file(&ran).is_ok()
    };
    git(&worktree.path, &argv!["hash-object", "feature.txt"]);
    assert!(look_again());

    let mut steps = Vec::new();
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    steps.push(("open", look_again()));
    let card = fixture.card(task.id).await;
    steps.push(("card", look_again()));
    fixture.forge.refresh(task.id).await.unwrap();
    steps.push(("refresh", look_again()));
    let merged = MergeOutcome::Merged {
        url: PR_URL.to_owned(),
        head,
    };
    assert_eq!(fixture.press(card.id, MERGE_OPTION_ID).await, merged);
    steps.push(("merge", look_again()));
    steps.retain(|(_, has_run)| *has_run);
    assert_eq!(steps, [], "the filter ran");
}

#[derive(Debug, Default)]
struct HeldBack(std::sync::atomic::AtomicBool);

impl ExitGuard for HeldBack {
    fn may_leave(&self) -> Leaving<'_> {
        self.before_leaving()
    }

    fn before_leaving(&self) -> Leaving<'_> {
        let held = self.0.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            if held {
                Err(StaysHere("the laptop was not heard yet".to_owned()))
            } else {
                Ok(())
            }
        })
    }
}

#[tokio::test]
async fn nothing_is_pushed_or_merged_while_work_has_to_stay_here() {
    let fixture = Fixture::new();
    let guard = Arc::new(HeldBack::default());
    let hold = |held| guard.0.store(held, std::sync::atomic::Ordering::SeqCst);
    let held: Arc<dyn ExitGuard> = Arc::<HeldBack>::clone(&guard);
    fixture.store.guard_exit(held);
    hold(true);
    let (task, _, head) = fixture.task_with_worktree().await;
    let stays = fixture.forge.open_pr(task.id, &head).await;
    assert!(matches!(stays, Err(Error::StaysHere(_))), "{stays:?}");
    let pushed = git(
        &fixture.remote,
        &argv!["for-each-ref", "refs/heads/crewdeck"],
    );
    assert_eq!(pushed, "");
    assert!(fixture.gh_commands_named("create").is_empty());

    hold(false);
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let card = fixture.card(task.id).await;
    hold(true);
    let outcome = fixture.press(card.id, "merge").await;
    assert!(
        refused(&outcome).contains("Nothing was merged"),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 0);

    hold(false);
    let card = fixture.card(task.id).await;
    let outcome = fixture.press(card.id, "merge").await;
    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 1);
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crewdeck_forge::{CheckState, Error, Forge, MergeCardOutcome, MergeOutcome, PullRequestState};
use crewdeck_git::Git;
use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, CardShape, CareLevel, ReviewFinding, ReviewRequest, ReviewVerdict,
    SessionRole, Task, TaskEventKind, TaskState,
};
use serde_json::{Value, json};
use tempfile::TempDir;

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
}

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    remote: PathBuf,
    worktrees: PathBuf,
    state_path: PathBuf,
    log_path: PathBuf,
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
        git(&repo, &argv!["remote", "add", "origin", remote.clone()]);
        git(&repo, &argv!["push", "-q", "-u", "origin", "main"]);

        let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).unwrap());
        let gh_dir = temp.path().join("fake gh bin");
        let state_path = temp.path().join("fake-gh-state.json");
        let log_path = temp.path().join("fake-gh-log.jsonl");
        fs::create_dir(&gh_dir).unwrap();
        fs::write(
            &state_path,
            serde_json::to_string_pretty(&json!({
                "prs": [],
                "nextNumber": 1,
                "head": "",
                "mergeable": "MERGEABLE",
                "mergeStateStatus": "CLEAN",
                "isDraft": false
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
        let forge = Forge::with_gh_search_path(Arc::clone(&store), worktrees.clone(), search_path);
        Self {
            _temp: temp,
            repo,
            remote,
            worktrees,
            state_path,
            log_path,
            store,
            forge,
        }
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
        self.set_fake_head(&head);
        (task, worktree, head)
    }

    async fn open_pr(&self) -> (Task, String, crewdeck_forge::PullRequest) {
        let (task, _, head) = self.task_with_worktree().await;
        let pr = self.forge.open_pr(task.id).await.unwrap();
        (task, head, pr)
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

    fn set_fake_head(&self, head: &str) {
        let mut state = self.state();
        state["head"] = Value::from(head);
        self.write_state(&state);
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

    fn set_fake_auth_error(&self, message: &str) {
        let mut state = self.state();
        state["authError"] = Value::from(message);
        self.write_state(&state);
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

fn install_fake_gh(gh_dir: &Path, state_path: &Path, log_path: &Path) {
    let binary = env!("CARGO_BIN_EXE_crewdeck-fake-gh");
    #[cfg(windows)]
    {
        fs::copy(binary, gh_dir.join("gh.exe")).unwrap();
        fs::write(
            gh_dir.join("crewdeck-fake-gh-config.json"),
            serde_json::to_string_pretty(&json!({
                "state": state_path,
                "log": log_path
            }))
            .unwrap(),
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    {
        let wrapper = gh_dir.join("gh");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec {} --state {} --log {} \"$@\"\n",
                shell_quote(binary),
                shell_quote(&state_path.to_string_lossy()),
                shell_quote(&log_path.to_string_lossy())
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

#[cfg(not(windows))]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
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
        "detailsUrl": format!("https://github.example.test/checks/{name}")
    })
}

fn assert_safe_merge_args(args: &[String], head: &str) {
    assert!(args.iter().any(|arg| arg == "--squash"), "{args:?}");
    let pinned = args
        .windows(2)
        .any(|pair| pair[0] == "--match-head-commit" && pair[1] == head);
    assert!(pinned, "{args:?}");
    for forbidden in ["--admin", "--auto", "--force", "--force-with-lease"] {
        assert!(!args.iter().any(|arg| arg == forbidden), "{args:?}");
    }
}

#[tokio::test]
async fn open_creates_a_pull_request_and_records_its_url_and_head() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;

    let pr = fixture.forge.open_pr(task.id).await.unwrap();

    assert_eq!(pr.number, 1);
    assert_eq!(pr.url, "https://github.example.test/acme/demo/pull/1");
    assert_eq!(pr.head, head);
    assert_eq!(pr.branch, worktree.branch);
    assert_eq!(pr.base, "main");
    assert_eq!(pr.state, PullRequestState::Open);
    assert!(pr.is_merge_ready());
    assert_eq!(fixture.remote_branch_head(&worktree.branch), head);
    let creates = fixture.gh_commands_named("create");
    assert_eq!(creates.len(), 1, "{creates:?}");
    assert!(
        creates[0]
            .windows(2)
            .any(|pair| pair[0] == "--base" && pair[1] == "main")
    );
    assert!(
        creates[0]
            .windows(2)
            .any(|pair| pair[0] == "--head" && pair[1] == worktree.branch)
    );
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestOpened { url, head: event_head, number: 1, branch }
                if url == &pr.url && event_head == &head && branch == &worktree.branch
        )),
        "{events:?}"
    );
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
        &format!(
            "#!/bin/sh\ntouch '{}'\n",
            marker.to_string_lossy().replace('\\', "/")
        ),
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

    fixture.forge.open_pr(task.id).await.unwrap();

    assert_eq!(fixture.remote_branch_head(&worktree.branch), head);
    assert!(!marker.exists());
}

#[tokio::test]
async fn open_starts_no_program_that_the_project_settings_name_in_a_task_folder() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let slashes = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let marker = fixture.repo.join("ran");
    for program in ["hooks/pre-push", "hooks/post-index-change", "monitor"] {
        let program = format!("own/{program}");
        write_file(
            &worktree.path,
            &program,
            &format!("#!/bin/sh\ntouch '{}'\n", slashes(&marker)),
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
    let own = slashes(&worktree.path.join("own"));
    let hooks = format!("{own}/hooks");
    let monitor = format!("'{own}/monitor'");
    git(&fixture.repo, &argv!["config", "core.hooksPath", hooks]);
    git(&fixture.repo, &argv!["config", "core.fsmonitor", monitor]);

    fixture.forge.open_pr(task.id).await.unwrap();

    assert!(!marker.exists());
    git(&fixture.repo, &argv!["config", "--unset", "core.hooksPath"]);
    git(&fixture.repo, &argv!["config", "--unset", "core.fsmonitor"]);
    assert_eq!(fixture.remote_branch_head(&worktree.branch), head);
}

#[tokio::test]
async fn open_refuses_a_worktree_with_uncommitted_changes() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.task_with_worktree().await;
    write_file(&worktree.path, "feature.txt", "changed\n");
    write_file(&worktree.path, "notes.txt", "untracked\n");

    let error = fixture.forge.open_pr(task.id).await.unwrap_err();

    let Error::WorktreeDirty { task_id, ref files } = error else {
        panic!("expected dirty worktree error, got {error}");
    };
    assert_eq!(task_id, task.id);
    let mut paths = files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    paths.sort_unstable();
    assert_eq!(paths, ["feature.txt", "notes.txt"]);
    let message = error.to_string();
    assert!(
        message.contains("feature.txt") && message.contains("notes.txt"),
        "{message}"
    );
    assert_nothing_pushed_or_opened(&fixture, &task, &worktree.branch);
}

#[tokio::test]
async fn open_refuses_a_branch_with_no_commits_ahead_of_base() {
    let fixture = Fixture::new();
    let task = fixture.task().await;
    let git_repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
    let worktree = git_repo.create_worktree(task.id, "main").await.unwrap();

    let error = fixture.forge.open_pr(task.id).await.unwrap_err();

    assert!(
        matches!(
            &error,
            Error::NoCommitsAheadOfBase { task_id, branch, base }
                if *task_id == task.id && branch == &worktree.branch && base == "main"
        ),
        "{error}"
    );
    assert_nothing_pushed_or_opened(&fixture, &task, &worktree.branch);
}

fn assert_nothing_pushed_or_opened(fixture: &Fixture, task: &Task, branch: &str) {
    assert!(
        fixture.gh_commands().is_empty(),
        "{:?}",
        fixture.gh_commands()
    );
    let remote = git(&fixture.repo, &argv!["ls-remote", "origin", branch]);
    assert!(remote.is_empty(), "{remote}");
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::PullRequestOpened { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn open_finds_the_existing_pull_request_instead_of_creating_another() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.task_with_worktree().await;
    let first = fixture.forge.open_pr(task.id).await.unwrap();

    let second = fixture.forge.open_pr(task.id).await.unwrap();

    assert_eq!(second.url, first.url);
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::PullRequestOpened { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn status_reads_a_green_pull_request_as_typed_data() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(status.state, PullRequestState::Open);
    assert!(!status.draft);
    assert_eq!(status.head, head);
    assert_eq!(status.checks.len(), 1);
    assert_eq!(status.checks[0].state, CheckState::Passed);
    assert!(status.is_merge_ready());
    assert_eq!(status.readiness_problem(), None);
}

#[tokio::test]
async fn status_never_treats_a_red_check_as_green() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("FAILURE"))]);

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(status.checks[0].state, CheckState::Failed);
    assert!(!status.is_merge_ready());
    assert_eq!(
        status.readiness_problem().as_deref(),
        Some("check test is failed")
    );
}

#[tokio::test]
async fn status_never_treats_a_pending_check_as_green() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run("test", "IN_PROGRESS", None)]);

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(status.checks[0].state, CheckState::Pending);
    assert!(!status.is_merge_ready());
}

#[tokio::test]
async fn status_never_treats_an_unknown_check_as_green() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![json!({
        "__typename": "SomethingElse",
        "name": "mystery"
    })]);

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(status.checks[0].state, CheckState::Unknown);
    assert!(!status.is_merge_ready());
}

#[tokio::test]
async fn merge_card_is_posted_with_link_checks_and_recommended_merge_button() {
    let fixture = Fixture::new();
    let (task, head, pr) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run(
        "build <fast>",
        "COMPLETED",
        Some("SUCCESS"),
    )]);

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    let MergeCardOutcome::Posted(card) = outcome else {
        panic!("expected a posted merge card, got {outcome:?}");
    };
    assert_eq!(card.title, format!("Merge \"{}\"?", pr.title));
    assert!(card.body_html.contains(&pr.url), "{}", card.body_html);
    assert!(card.body_html.contains("PR #1"), "{}", card.body_html);
    assert!(card.body_html.contains(&head[..12]), "{}", card.body_html);
    assert!(
        card.body_html.contains("build &lt;fast&gt;: passed"),
        "{}",
        card.body_html
    );
    assert!(
        !card.body_html.contains("build <fast>"),
        "{}",
        card.body_html
    );
    let CardShape::Decision { options, .. } = &card.shape else {
        panic!("merge card was not a decision");
    };
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].id, crewdeck_forge::MERGE_OPTION_ID);
    assert!(options[0].recommended);
    assert_eq!(options[1].id, crewdeck_forge::DECLINE_OPTION_ID);
    assert!(!options[1].recommended);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeCardPosted { card_id, url, head: event_head }
                if *card_id == card.id && url == &pr.url && event_head == &head
        )),
        "{events:?}"
    );

    let again = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(matches!(again, MergeCardOutcome::Existing(existing) if existing.id == card.id));
}

#[tokio::test]
async fn a_default_care_merge_card_is_not_posted_without_a_review_at_that_head() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture
        .store
        .writer()
        .set_project_care(task.project_id, CareLevel::Default)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(matches!(outcome, MergeCardOutcome::NotReady(_)));
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::PullRequestMergeCardPosted { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_commit_after_review_refuses_merge_and_posts_no_card_for_the_unreviewed_head() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    fixture
        .store
        .writer()
        .set_project_care(task.project_id, CareLevel::Default)
        .await
        .unwrap();
    fixture.record_review(&task, &head).await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("reviewed merge card was not posted");
    };
    let moved_head = "f".repeat(40);
    let moved_for_fake = moved_head.clone();
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(moved_for_fake));
    });
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    let MergeOutcome::HeadMoved {
        expected_head,
        actual_head,
        fresh_card,
    } = outcome
    else {
        panic!("expected head-moved refusal, got {outcome:?}");
    };
    assert_eq!(expected_head, head);
    assert_eq!(actual_head, moved_head);
    assert_eq!(fresh_card, None);
    assert!(fixture.gh_commands_named("merge").is_empty());
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    let refusal = events.iter().find_map(|event| {
        let TaskEventKind::PullRequestMergeRefused {
            card_id, reason, ..
        } = &event.kind
        else {
            return None;
        };
        (*card_id == card.id).then_some(reason)
    });
    assert!(
        refusal.is_some_and(|reason| reason.contains("a new review is needed")),
        "{events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::PullRequestMergeCardPosted { .. }))
            .count(),
        1,
        "{events:?}"
    );
}

#[tokio::test]
async fn merge_card_is_not_posted_when_checks_are_not_green() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run("test", "IN_PROGRESS", None)]);

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(matches!(outcome, MergeCardOutcome::NotReady(_)));
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn merge_runs_only_after_yes_at_the_card_head() {
    let fixture = Fixture::new();
    let (task, head, pr) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    assert!(fixture.gh_commands_named("merge").is_empty());

    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(
            outcome,
            MergeOutcome::Merged { ref url, head: ref merged_head }
                if url == &pr.url && merged_head == &head
        ),
        "{outcome:?}"
    );
    let merges = fixture.gh_commands_named("merge");
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_safe_merge_args(&merges[0], &head);
    assert_eq!(fixture.state()["prs"][0]["state"], "MERGED");
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMerged { url, head: event_head }
                if url == &pr.url && event_head == &head
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_merge_accepted_without_a_merged_state_is_not_reported_as_merged() {
    let fixture = Fixture::new();
    let (task, head, pr) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(true);
    fixture.write_state(&state);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    let MergeOutcome::Accepted { status } = outcome else {
        panic!("expected merge acceptance, got {outcome:?}");
    };
    assert_eq!(status.state, PullRequestState::Open);
    assert_eq!(fixture.state()["prs"][0]["state"], "OPEN");
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeAccepted { card_id, url, head: event_head }
                if *card_id == card.id && url == &pr.url && event_head == &head
        )),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::PullRequestMerged { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn merge_does_not_run_before_the_card_is_answered() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };

    let error = fixture.forge.merge_answered(card.id).await.unwrap_err();

    assert!(matches!(error, Error::MergeCardUnanswered(id) if id == card.id));
    assert!(fixture.gh_commands_named("merge").is_empty());
}

#[tokio::test]
async fn merge_does_not_run_when_the_answer_is_not_yes() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::DECLINE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    assert_eq!(outcome, MergeOutcome::Declined);
    assert!(fixture.gh_commands_named("merge").is_empty());
}

#[tokio::test]
async fn head_moved_refuses_merge_and_posts_a_fresh_card_at_the_new_head() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    let moved_head = "f".repeat(40);
    let moved_for_fake = moved_head.clone();
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(moved_for_fake));
    });
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    let MergeOutcome::HeadMoved {
        expected_head,
        actual_head,
        fresh_card,
    } = outcome
    else {
        panic!("expected head-moved refusal, got {outcome:?}");
    };
    assert_eq!(expected_head, head);
    assert_eq!(actual_head, moved_head);
    let fresh_card = fresh_card.unwrap();
    assert_ne!(fresh_card.id, card.id);
    assert!(fixture.gh_commands_named("merge").is_empty());
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeRefused {
                card_id,
                expected_head: expected,
                actual_head: Some(actual),
                ..
            } if *card_id == card.id && expected == &head && actual == &moved_head
        )),
        "{events:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeCardPosted { card_id, head: event_head, .. }
                if *card_id == fresh_card.id && event_head == &moved_head
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn merge_is_refused_when_checks_turn_red_after_the_yes() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("FAILURE"))]);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(outcome, MergeOutcome::NotReady { .. }),
        "{outcome:?}"
    );
    assert!(fixture.gh_commands_named("merge").is_empty());
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeRefused { card_id, reason, .. }
                if *card_id == card.id && reason == "check test is failed"
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn gh_not_signed_in_is_a_typed_error_showing_the_login_command() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.task_with_worktree().await;
    fixture.set_fake_auth_error("fatal: not logged in to github.com; run gh auth login");

    let error = fixture.forge.open_pr(task.id).await.unwrap_err();

    let Error::NotSignedIn { stderr } = error else {
        panic!("expected not-signed-in error, got {error}");
    };
    assert!(stderr.contains("not logged in"), "{stderr}");
    assert!(
        error_text(&Error::NotSignedIn { stderr }).contains(crewdeck_forge::GH_SIGN_IN_COMMAND)
    );
}

fn error_text(error: &Error) -> String {
    error.to_string()
}

#[tokio::test]
async fn gh_missing_is_a_typed_error() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.task_with_worktree().await;
    let empty = tempfile::tempdir().unwrap();
    let forge = Forge::with_gh_search_path(
        Arc::clone(&fixture.store),
        fixture.worktrees.clone(),
        empty.path().as_os_str().to_os_string(),
    );

    let error = forge.open_pr(task.id).await.unwrap_err();

    assert!(matches!(error, Error::GhMissing { .. }), "{error}");
}

#[tokio::test]
async fn missing_origin_is_a_typed_no_remote_error() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.task_with_worktree().await;
    git(&fixture.repo, &argv!["remote", "remove", "origin"]);

    let error = fixture.forge.open_pr(task.id).await.unwrap_err();

    assert!(
        matches!(error, Error::NoRemote { ref remote, .. } if remote == "origin"),
        "{error}"
    );
}

#[tokio::test]
async fn a_rejected_push_is_a_typed_error() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.task_with_worktree().await;
    let other = fixture._temp.path().join("other clone");
    git(
        fixture._temp.path(),
        &argv!["clone", "-q", fixture.repo.clone(), other.clone()],
    );
    git(&other, &argv!["config", "user.name", "other"]);
    git(&other, &argv!["config", "user.email", "other@example.test"]);
    write_file(&other, "other.txt", "other\n");
    git(&other, &argv!["add", "other.txt"]);
    git(&other, &argv!["commit", "-q", "-m", "other"]);
    git(
        &other,
        &argv![
            "push",
            "-q",
            fixture.remote.clone(),
            format!("HEAD:refs/heads/{}", worktree.branch),
        ],
    );

    let error = fixture.forge.open_pr(task.id).await.unwrap_err();

    assert!(matches!(error, Error::PushRejected { .. }), "{error}");
}

#[tokio::test]
async fn a_new_merge_card_expires_a_stale_card_at_the_old_head() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(stale) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    let moved_head = "e".repeat(40);
    let moved_for_fake = moved_head.clone();
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(moved_for_fake));
    });

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    let MergeCardOutcome::Posted(fresh) = outcome else {
        panic!("expected a fresh merge card, got {outcome:?}");
    };
    assert_ne!(fresh.id, stale.id);
    let cards = fixture.store.reader().unwrap().cards(task.id).unwrap();
    let stale = cards.iter().find(|card| card.id == stale.id).unwrap();
    assert!(stale.resolved_at_ms.is_some());
    let CardShape::Decision { expired_at_ms, .. } = &stale.shape else {
        panic!("stale card was not a decision");
    };
    assert!(expired_at_ms.is_some());
    let open = fixture
        .store
        .reader()
        .unwrap()
        .open_decisions(task.id)
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, fresh.id);
}

#[tokio::test]
async fn status_reads_a_draft_pull_request_as_not_mergeable() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.update_fake_pr(|pr| {
        pr.insert("isDraft".to_owned(), Value::from(true));
        pr.insert("mergeStateStatus".to_owned(), Value::from("DRAFT"));
    });

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert!(status.draft);
    assert_eq!(status.merge_state, crewdeck_forge::MergeState::Draft);
    assert!(!status.is_merge_ready());
    assert_eq!(
        status.readiness_problem().as_deref(),
        Some("pull request is a draft")
    );
}

#[tokio::test]
async fn status_reads_conflicting_mergeability_as_not_mergeable() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.update_fake_pr(|pr| {
        pr.insert("mergeable".to_owned(), Value::from("CONFLICTING"));
        pr.insert("mergeStateStatus".to_owned(), Value::from("DIRTY"));
    });

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(status.mergeable, crewdeck_forge::Mergeable::Conflicting);
    assert!(!status.is_merge_ready());
    assert_eq!(
        status.readiness_problem().as_deref(),
        Some("pull request mergeability is conflicting")
    );
}

#[tokio::test]
async fn status_reads_closed_and_merged_pull_request_states() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.update_fake_pr(|pr| {
        pr.insert("state".to_owned(), Value::from("CLOSED"));
    });

    let closed = fixture.forge.pr_status(task.id).await.unwrap();
    assert_eq!(closed.state, PullRequestState::Closed);
    assert!(!closed.is_merge_ready());

    fixture.update_fake_pr(|pr| {
        pr.insert("state".to_owned(), Value::from("MERGED"));
    });
    let merged = fixture.forge.pr_status(task.id).await.unwrap();
    assert_eq!(merged.state, PullRequestState::Merged);
    assert!(!merged.is_merge_ready());
}

#[tokio::test]
async fn repeating_merge_answered_after_a_merge_is_idempotent() {
    let fixture = Fixture::new();
    let (task, head, pr) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let first = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(matches!(first, MergeOutcome::Merged { .. }), "{first:?}");

    let second = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(
            second,
            MergeOutcome::Merged { ref url, head: ref merged_head }
                if url == &pr.url && merged_head == &head
        ),
        "{second:?}"
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::PullRequestMerged { .. }))
            .count(),
        1,
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::PullRequestMergeRefused { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn replaying_an_old_yes_after_a_decline_at_the_new_head_changes_nothing() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(old_card) = fixture.forge.merge_card(task.id).await.unwrap()
    else {
        panic!("merge card was not posted");
    };
    fixture
        .store
        .writer()
        .answer_decision(old_card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let moved_head = "f".repeat(40);
    let moved_for_fake = moved_head.clone();
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(moved_for_fake));
    });
    let first = fixture.forge.merge_answered(old_card.id).await.unwrap();
    let MergeOutcome::HeadMoved {
        fresh_card: Some(ref fresh_card),
        ..
    } = first
    else {
        panic!("expected a fresh card at the new head, got {first:?}");
    };
    fixture
        .store
        .writer()
        .answer_decision(fresh_card.id, crewdeck_forge::DECLINE_OPTION_ID, None)
        .await
        .unwrap();
    assert_eq!(
        fixture.forge.merge_answered(fresh_card.id).await.unwrap(),
        MergeOutcome::Declined
    );
    let reader = fixture.store.reader().unwrap();
    let events_before = reader.events(task.id).unwrap();
    let cards_before = reader.cards(task.id).unwrap();

    for _ in 0..2 {
        let replay = fixture.forge.merge_answered(old_card.id).await.unwrap();
        let MergeOutcome::HeadMoved {
            ref expected_head,
            ref actual_head,
            fresh_card: Some(ref replayed_card),
        } = replay
        else {
            panic!("expected the earlier head-moved outcome, got {replay:?}");
        };
        assert_eq!(expected_head, &head);
        assert_eq!(actual_head, &moved_head);
        assert_eq!(replayed_card.id, fresh_card.id);
    }
    let card_outcome = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(
        matches!(card_outcome, MergeCardOutcome::Declined(ref card) if card.id == fresh_card.id),
        "{card_outcome:?}"
    );

    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.events(task.id).unwrap(), events_before);
    assert_eq!(reader.cards(task.id).unwrap(), cards_before);
    assert!(reader.open_decisions(task.id).unwrap().is_empty());
    assert!(fixture.gh_commands_named("merge").is_empty());
}

#[tokio::test]
async fn replaying_a_refused_yes_returns_the_same_refusal_without_new_events() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("FAILURE"))]);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let first = fixture.forge.merge_answered(card.id).await.unwrap();
    let events_before = fixture.store.reader().unwrap().events(task.id).unwrap();
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("SUCCESS"))]);

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    assert_eq!(replay, first);
    assert_eq!(
        replay,
        MergeOutcome::NotReady {
            reason: "check test is failed".to_owned()
        }
    );
    assert_eq!(
        fixture.store.reader().unwrap().events(task.id).unwrap(),
        events_before
    );
    assert!(fixture.gh_commands_named("merge").is_empty());
}

#[tokio::test]
async fn replaying_an_accepted_yes_does_not_merge_again() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(true);
    fixture.write_state(&state);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let first = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(matches!(first, MergeOutcome::Accepted { .. }), "{first:?}");
    let events_before = fixture.store.reader().unwrap().events(task.id).unwrap();

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(replay, MergeOutcome::Accepted { .. }),
        "{replay:?}"
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
    assert_eq!(
        fixture.store.reader().unwrap().events(task.id).unwrap(),
        events_before
    );
}

#[tokio::test]
async fn no_merge_card_is_posted_again_at_a_head_the_user_declined() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::DECLINE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Declined(ref declined) if declined.id == card.id),
        "{outcome:?}"
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .len(),
        1
    );

    let moved_head = "a".repeat(40);
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(moved_head));
    });
    let at_new_head = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(
        matches!(at_new_head, MergeCardOutcome::Posted(_)),
        "{at_new_head:?}"
    );
}

#[tokio::test]
async fn no_merge_card_is_posted_again_while_an_accepted_merge_is_queued() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(true);
    fixture.write_state(&state);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let merged = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(
        matches!(merged, MergeOutcome::Accepted { .. }),
        "{merged:?}"
    );
    let events_before = fixture.store.reader().unwrap().events(task.id).unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Approved(ref approved) if approved.id == card.id),
        "{outcome:?}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.cards(task.id).unwrap().len(), 1);
    assert_eq!(reader.events(task.id).unwrap(), events_before);
}

async fn queued_merge(fixture: &Fixture) -> (Task, String, String, crewdeck_types::Card) {
    let (task, head, pr) = fixture.open_pr().await;
    let posted = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(matches!(posted, MergeCardOutcome::Posted(_)), "{posted:?}");
    let card = fixture
        .store
        .reader()
        .unwrap()
        .cards(task.id)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(true);
    fixture.write_state(&state);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let accepted = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(
        matches!(accepted, MergeOutcome::Accepted { .. }),
        "{accepted:?}"
    );
    (task, head, pr.url, card)
}

fn drop_from_merge_queue(fixture: &Fixture) {
    fixture.update_fake_pr(|pr| {
        pr.insert("isInMergeQueue".to_owned(), Value::from(false));
    });
}

fn dropped_events(
    events: &[crewdeck_types::TaskEvent],
) -> Vec<(crewdeck_types::CardId, String, String)> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::PullRequestMergeDropped { card_id, url, head } => {
                Some((*card_id, url.clone(), head.clone()))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_merge_dropped_by_github_is_recorded_and_asked_again_once() {
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    drop_from_merge_queue(&fixture);

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    let MergeCardOutcome::Posted(fresh) = outcome else {
        panic!("expected a fresh merge card, got {outcome:?}");
    };
    assert_ne!(fresh.id, card.id);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        dropped_events(&events),
        vec![(card.id, url.clone(), head.clone())]
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeCardPosted { card_id, url: event_url, head: event_head }
                if *card_id == fresh.id && *event_url == url && *event_head == head
        )),
        "{events:?}"
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);

    let again = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(
        matches!(again, MergeCardOutcome::Existing(ref existing) if existing.id == fresh.id),
        "{again:?}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.cards(task.id).unwrap().len(), 2);
    assert_eq!(reader.events(task.id).unwrap(), events);

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(
        matches!(replay, MergeOutcome::Dropped { fresh_card: Some(ref replayed) } if replayed.id == fresh.id),
        "{replay:?}"
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
    assert_eq!(reader.events(task.id).unwrap(), events);

    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(false);
    fixture.write_state(&state);
    fixture
        .store
        .writer()
        .answer_decision(fresh.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let merged = fixture.forge.merge_answered(fresh.id).await.unwrap();
    assert_eq!(
        merged,
        MergeOutcome::Merged {
            url,
            head: head.clone()
        }
    );
    let merges = fixture.gh_commands_named("merge");
    assert_eq!(merges.len(), 2);
    assert_safe_merge_args(&merges[1], &head);
}

#[tokio::test]
async fn replaying_an_accepted_yes_after_github_dropped_it_asks_again_without_merging() {
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    drop_from_merge_queue(&fixture);

    let outcome = fixture.forge.merge_answered(card.id).await.unwrap();

    let MergeOutcome::Dropped {
        fresh_card: Some(fresh),
    } = outcome
    else {
        panic!("expected a dropped merge with a fresh card, got {outcome:?}");
    };
    assert_ne!(fresh.id, card.id);
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(dropped_events(&events), vec![(card.id, url, head)]);

    let again = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(
        matches!(again, MergeCardOutcome::Existing(ref existing) if existing.id == fresh.id),
        "{again:?}"
    );
    let replay = fixture.forge.merge_answered(card.id).await.unwrap();
    assert_eq!(
        replay,
        MergeOutcome::Dropped {
            fresh_card: Some(fresh)
        }
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.events(task.id).unwrap(), events);
    assert_eq!(reader.cards(task.id).unwrap().len(), 2);
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
}

fn land_queued_merge_after_next_view(fixture: &Fixture) {
    let mut state = fixture.state();
    state["landQueuedMergeAfterView"] = Value::from(true);
    fixture.write_state(&state);
}

fn assert_merged_not_dropped(fixture: &Fixture, task: &Task, url: &str, head: &str) {
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(dropped_events(&events).is_empty(), "{events:?}");
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMerged { url: event_url, head: event_head }
                if event_url == url && event_head == head
        )),
        "{events:?}"
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
}

#[tokio::test]
async fn a_queued_merge_landing_during_a_merge_card_poll_is_not_called_dropped() {
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    land_queued_merge_after_next_view(&fixture);

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Approved(ref approved) if approved.id == card.id),
        "{outcome:?}"
    );
    let merged = fixture.forge.merge_answered(card.id).await.unwrap();
    assert_eq!(
        merged,
        MergeOutcome::Merged {
            url: url.clone(),
            head: head.clone()
        }
    );
    assert_merged_not_dropped(&fixture, &task, &url, &head);
}

#[tokio::test]
async fn a_queued_merge_landing_during_a_replayed_yes_is_not_called_dropped() {
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    land_queued_merge_after_next_view(&fixture);

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(replay, MergeOutcome::Accepted { .. }),
        "{replay:?}"
    );
    let merged = fixture.forge.merge_answered(card.id).await.unwrap();
    assert_eq!(
        merged,
        MergeOutcome::Merged {
            url: url.clone(),
            head: head.clone()
        }
    );
    assert_merged_not_dropped(&fixture, &task, &url, &head);
}

fn move_fake_head(fixture: &Fixture, head: &str) {
    let head = head.to_owned();
    fixture.update_fake_pr(|pr| {
        pr.insert("headRefOid".to_owned(), Value::from(head));
    });
}

fn refusals_for(
    events: &[crewdeck_types::TaskEvent],
    card: crewdeck_types::CardId,
) -> Vec<(String, Option<String>)> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::PullRequestMergeRefused {
                card_id,
                expected_head,
                actual_head,
                ..
            } if *card_id == card => Some((expected_head.clone(), actual_head.clone())),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn replaying_an_accepted_yes_after_a_merge_at_a_newer_head_never_claims_the_old_head_merged()
{
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    drop_from_merge_queue(&fixture);
    let moved_head = "b".repeat(40);
    move_fake_head(&fixture, &moved_head);
    let mut state = fixture.state();
    state["queueOnMerge"] = Value::from(false);
    fixture.write_state(&state);
    let MergeCardOutcome::Posted(fresh) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted at the new head");
    };
    fixture
        .store
        .writer()
        .answer_decision(fresh.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let merged = fixture.forge.merge_answered(fresh.id).await.unwrap();
    assert_eq!(
        merged,
        MergeOutcome::Merged {
            url: url.clone(),
            head: moved_head.clone()
        }
    );

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(
            replay,
            MergeOutcome::HeadMoved { ref expected_head, ref actual_head, .. }
                if *expected_head == head && *actual_head == moved_head
        ),
        "{replay:?}"
    );
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    let merged_heads = events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::PullRequestMerged { head, .. } => Some(head.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(merged_heads, vec![moved_head.clone()]);
    assert!(dropped_events(&events).is_empty(), "{events:?}");
    assert_eq!(
        refusals_for(&events, card.id),
        vec![(head.clone(), Some(moved_head.clone()))]
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .len(),
        2
    );

    let again = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(
        matches!(
            again,
            MergeOutcome::HeadMoved { ref expected_head, ref actual_head, .. }
                if *expected_head == head && *actual_head == moved_head
        ),
        "{again:?}"
    );
    assert_eq!(
        fixture.store.reader().unwrap().events(task.id).unwrap(),
        events
    );
    assert_eq!(fixture.gh_commands_named("merge").len(), 2);
}

#[tokio::test]
async fn replaying_an_accepted_yes_after_the_queue_dropped_it_and_the_head_moved_asks_at_the_new_head()
 {
    let fixture = Fixture::new();
    let (task, head, url, card) = queued_merge(&fixture).await;
    drop_from_merge_queue(&fixture);
    let moved_head = "c".repeat(40);
    move_fake_head(&fixture, &moved_head);

    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    let MergeOutcome::HeadMoved {
        expected_head,
        actual_head,
        fresh_card: Some(fresh),
    } = replay
    else {
        panic!("expected a head-moved refusal with a fresh card, got {replay:?}");
    };
    assert_eq!(expected_head, head);
    assert_eq!(actual_head, moved_head);
    assert_ne!(fresh.id, card.id);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(dropped_events(&events).is_empty(), "{events:?}");
    assert!(
        !events
            .iter()
            .any(|event| matches!(&event.kind, TaskEventKind::PullRequestMerged { .. })),
        "{events:?}"
    );
    assert_eq!(
        refusals_for(&events, card.id),
        vec![(head.clone(), Some(moved_head.clone()))]
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::PullRequestMergeCardPosted { card_id, url: event_url, head: event_head }
                if *card_id == fresh.id && *event_url == url && *event_head == moved_head
        )),
        "{events:?}"
    );

    let again = fixture.forge.merge_answered(card.id).await.unwrap();
    assert_eq!(
        again,
        MergeOutcome::HeadMoved {
            expected_head: head,
            actual_head: moved_head,
            fresh_card: Some(fresh.clone()),
        }
    );
    let polled = fixture.forge.merge_card(task.id).await.unwrap();
    assert!(
        matches!(polled, MergeCardOutcome::Existing(ref existing) if existing.id == fresh.id),
        "{polled:?}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.events(task.id).unwrap(), events);
    assert_eq!(reader.cards(task.id).unwrap().len(), 2);
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
}

#[tokio::test]
async fn the_merge_queue_lookup_goes_to_the_pull_request_host() {
    let fixture = Fixture::new();
    let (task, _, _, _) = queued_merge(&fixture).await;

    fixture.forge.merge_card(task.id).await.unwrap();

    let lookups = fixture
        .gh_commands()
        .into_iter()
        .filter(|args| args.len() >= 2 && args[0] == "api" && args[1] == "graphql")
        .collect::<Vec<_>>();
    assert!(!lookups.is_empty());
    for args in lookups {
        let host = args
            .windows(2)
            .find(|pair| pair[0] == "--hostname")
            .map(|pair| pair[1].as_str());
        assert_eq!(host, Some("github.example.test"), "{args:?}");
    }
}

#[tokio::test]
async fn no_merge_card_is_posted_again_while_auto_merge_is_pending() {
    let fixture = Fixture::new();
    let (task, _, _, card) = queued_merge(&fixture).await;
    fixture.update_fake_pr(|pr| {
        pr.insert("isInMergeQueue".to_owned(), Value::from(false));
        pr.insert(
            "autoMergeRequest".to_owned(),
            json!({ "enabledAt": "2026-12-17T00:00:00Z" }),
        );
    });
    let events_before = fixture.store.reader().unwrap().events(task.id).unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();
    let replay = fixture.forge.merge_answered(card.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Approved(ref approved) if approved.id == card.id),
        "{outcome:?}"
    );
    assert!(
        matches!(replay, MergeOutcome::Accepted { .. }),
        "{replay:?}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.cards(task.id).unwrap().len(), 1);
    assert_eq!(reader.events(task.id).unwrap(), events_before);
    assert_eq!(fixture.gh_commands_named("merge").len(), 1);
}

#[tokio::test]
async fn no_merge_card_is_posted_again_for_a_yes_not_yet_handled() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Approved(ref approved) if approved.id == card.id),
        "{outcome:?}"
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .len(),
        1
    );
    assert!(fixture.gh_commands_named("merge").is_empty());
}

#[tokio::test]
async fn a_fresh_merge_card_is_posted_after_a_refused_yes_when_checks_turn_green() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("FAILURE"))]);
    fixture
        .store
        .writer()
        .answer_decision(card.id, crewdeck_forge::MERGE_OPTION_ID, None)
        .await
        .unwrap();
    let refused = fixture.forge.merge_answered(card.id).await.unwrap();
    assert!(
        matches!(refused, MergeOutcome::NotReady { .. }),
        "{refused:?}"
    );
    fixture.set_fake_checks(vec![check_run("test", "COMPLETED", Some("SUCCESS"))]);

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    assert!(
        matches!(outcome, MergeCardOutcome::Posted(ref fresh) if fresh.id != card.id),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn merge_card_body_leads_with_one_line_of_what_is_approved() {
    let fixture = Fixture::new();
    let (task, head, pr) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![
        check_run("build", "COMPLETED", Some("SUCCESS")),
        check_run("test", "COMPLETED", Some("SUCCESS")),
    ]);

    let MergeCardOutcome::Posted(card) = fixture.forge.merge_card(task.id).await.unwrap() else {
        panic!("merge card was not posted");
    };

    let first_paragraph = card
        .body_html
        .split("</p>")
        .next()
        .unwrap()
        .trim_start_matches("<p>");
    assert_eq!(
        first_paragraph,
        format!(
            "<a href=\"{}\">PR #1</a> · head <code>{}</code> · checks: 2 passed",
            pr.url,
            &head[..12]
        )
    );
    assert!(
        card.body_html.contains("<li>build: passed</li>")
            && card.body_html.contains("<li>test: passed</li>"),
        "{}",
        card.body_html
    );
}

#[tokio::test]
async fn open_ignores_a_fork_pull_request_with_the_same_branch_name() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.task_with_worktree().await;
    let mut state = fixture.state();
    state["prs"] = json!([{
        "number": 99,
        "url": "https://github.example.test/acme/demo/pull/99",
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
    }]);
    fixture.write_state(&state);

    let pr = fixture.forge.open_pr(task.id).await.unwrap();

    assert_eq!(pr.url, "https://github.example.test/acme/demo/pull/1");
    assert_eq!(pr.head, head);
    assert!(!pr.cross_repository);
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
}

#[tokio::test]
async fn status_reads_legacy_status_context_checks_as_typed_data() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![
        json!({
            "__typename": "StatusContext",
            "context": "ci/linux",
            "state": "SUCCESS",
            "targetUrl": "https://github.example.test/checks/linux"
        }),
        json!({
            "__typename": "StatusContext",
            "context": "ci/windows",
            "state": "FAILURE",
            "targetUrl": "https://github.example.test/checks/windows"
        }),
        json!({
            "__typename": "StatusContext",
            "context": "ci/mac",
            "state": "PENDING",
            "targetUrl": "https://github.example.test/checks/mac"
        }),
    ]);

    let status = fixture.forge.pr_status(task.id).await.unwrap();

    assert_eq!(
        status
            .checks
            .iter()
            .map(|check| (check.name.as_str(), check.state))
            .collect::<Vec<_>>(),
        vec![
            ("ci/linux", CheckState::Passed),
            ("ci/windows", CheckState::Failed),
            ("ci/mac", CheckState::Pending),
        ]
    );
    assert!(!status.is_merge_ready());
}

#[tokio::test]
async fn merge_card_prepends_the_review_summary_for_the_matching_head() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.open_pr().await;
    fixture.set_fake_checks(vec![check_run("build", "COMPLETED", Some("SUCCESS"))]);
    fixture
        .store
        .writer()
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();
    fixture
        .store
        .writer()
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("swe-2-1-medium".to_owned()),
                mode: None,
                acp_session_id: "builder-acp".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reviewer = fixture
        .store
        .writer()
        .record_review_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("opus<review>".to_owned()),
                mode: None,
                acp_session_id: "review-acp".to_owned(),
                worktree_path: None,
                role: SessionRole::Reviewer,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            ReviewRequest {
                head: head.clone(),
                base: "base".to_owned(),
                builder_model: Some("swe-2-1-medium".to_owned()),
                reviewer_model: "opus<review>".to_owned(),
            },
        )
        .await
        .unwrap();
    fixture
        .store
        .writer()
        .record_review(
            reviewer.id,
            ReviewVerdict::NeedsChanges,
            "one <problem> needs fixing".to_owned(),
            vec![ReviewFinding {
                file: "feature.txt".to_owned(),
                line: Some(1),
                note: "check this".to_owned(),
            }],
        )
        .await
        .unwrap();

    let outcome = fixture.forge.merge_card(task.id).await.unwrap();

    let MergeCardOutcome::Posted(card) = outcome else {
        panic!("expected a posted merge card, got {outcome:?}");
    };
    let line = format!(
        "<p>Review: needs changes (1 finding) · opus&lt;review&gt; on Devin · head {}</p>",
        &head[..12]
    );
    assert!(card.body_html.starts_with(&line), "{}", card.body_html);
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{Error, Git, JoinOutcome, Joining, TaskWorktree};
use crewdeck_types::TaskId;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    git: Git,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn joining(head: &str, message: &str) -> Joining {
    Joining {
        head: head.to_owned(),
        message: message.to_owned(),
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo with spaces");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Mona Tester"]);
        git(&repo, &["config", "user.email", "mona@example.test"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        commit(&repo, "shared.txt", "one\ntwo\nthree\n", "initial");
        Self {
            git: Git::new(repo.clone(), temp.path().join("worktrees")),
            repo,
            _temp: temp,
        }
    }

    fn main(&self) -> String {
        git(&self.repo, &["rev-parse", "refs/heads/main"])
    }

    async fn task(&self, file: &str, content: &str, message: &str) -> (TaskWorktree, String) {
        let worktree = self
            .git
            .create_worktree(TaskId::new(), "main")
            .await
            .unwrap();
        let head = commit(&worktree.path, file, content, message);
        (worktree, head)
    }

    async fn two_joined(&self) -> ([(TaskWorktree, String); 2], String) {
        let one = self.task("one.txt", "one\n", "add one").await;
        let two = self.task("two.txt", "two\n", "add two").await;
        let combined = self
            .git
            .combine(
                &self.main(),
                &[joining(&one.1, "Merge one"), joining(&two.1, "Merge two")],
            )
            .await
            .unwrap();
        ([one, two], combined.head)
    }
}

#[tokio::test]
async fn combining_joins_the_exact_commits_without_touching_a_checkout() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let refs = git(&fixture.repo, &["for-each-ref"]);
    let (tasks, head) = fixture.two_joined().await;

    assert_eq!(fixture.main(), base);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");
    assert!(!fixture.repo.join("one.txt").exists());
    assert_eq!(
        git(&fixture.repo, &["for-each-ref", "refs/heads/main"]),
        refs.lines()
            .find(|line| line.ends_with("refs/heads/main"))
            .unwrap()
    );
    assert_eq!(
        git(
            &fixture.repo,
            &[
                "log",
                "--first-parent",
                "--format=%s|%an|%ae|%cn",
                &format!("{base}..{head}")
            ]
        ),
        "Merge two|Mona Tester|mona@example.test|Mona Tester\nMerge one|Mona Tester|mona@example.test|Mona Tester"
    );
    assert_eq!(
        git(&fixture.repo, &["rev-parse", &format!("{head}^2")]),
        tasks[1].1
    );
    assert_eq!(
        git(&fixture.repo, &["rev-parse", &format!("{head}^^2")]),
        tasks[0].1
    );
    assert_eq!(
        git(&fixture.repo, &["ls-tree", "--name-only", &head]),
        "one.txt\nshared.txt\ntwo.txt"
    );
}

#[tokio::test]
async fn combining_the_same_commits_again_gives_the_same_commit() {
    let fixture = Fixture::new();
    let (tasks, head) = fixture.two_joined().await;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let again = fixture
        .git
        .combine(
            &fixture.main(),
            &[
                joining(&tasks[0].1, "Merge one"),
                joining(&tasks[1].1, "Merge two"),
            ],
        )
        .await
        .unwrap();
    assert_eq!(again.head, head);
}

#[tokio::test]
async fn a_conflicting_task_is_left_out_and_the_others_still_join() {
    let fixture = Fixture::new();
    let first = fixture
        .task("shared.txt", "one\nfirst\nthree\n", "first")
        .await;
    let clash = fixture
        .task("shared.txt", "one\nclash\nthree\n", "clash")
        .await;
    let last = fixture.task("last.txt", "last\n", "last").await;

    let combined = fixture
        .git
        .combine(
            &fixture.main(),
            &[
                joining(&first.1, "Merge first"),
                joining(&clash.1, "Merge clash"),
                joining(&last.1, "Merge last"),
            ],
        )
        .await
        .unwrap();

    assert_eq!(
        combined.outcomes,
        [
            JoinOutcome::Joined,
            JoinOutcome::Conflicts(vec!["shared.txt".to_owned()]),
            JoinOutcome::Joined,
        ]
    );
    let shared = git(
        &fixture.repo,
        &["show", &format!("{}:shared.txt", combined.head)],
    );
    assert_eq!(shared, "one\nfirst\nthree");
}

#[tokio::test]
async fn the_oldest_tasks_are_left_out_when_only_later_ones_fit_together() {
    let fixture = Fixture::new();
    let mut old = Vec::new();
    for name in ["first", "second"] {
        let (worktree, _) = fixture.task("both.txt", name, name).await;
        commit(&worktree.path, "left.txt", name, name);
        let head = commit(&worktree.path, "right.txt", name, name);
        old.push(joining(&head, name));
    }
    let left = fixture.task("left.txt", "left\n", "left").await;
    let right = fixture.task("right.txt", "right\n", "right").await;
    let fitting = [joining(&left.1, "left"), joining(&right.1, "right")];
    let alone = fixture
        .git
        .combine(&fixture.main(), &fitting)
        .await
        .unwrap();

    let all = [old, fitting.to_vec()].concat();
    let combined = fixture.git.combine(&fixture.main(), &all).await.unwrap();

    let conflicts = JoinOutcome::Conflicts(vec!["left.txt".to_owned(), "right.txt".to_owned()]);
    assert_eq!(
        combined.outcomes,
        [
            conflicts.clone(),
            conflicts,
            JoinOutcome::Joined,
            JoinOutcome::Joined,
        ]
    );
    assert_eq!(combined.head, alone.head);
}

#[tokio::test]
async fn tasks_that_all_conflict_never_join_two() {
    let fixture = Fixture::new();
    let mut tasks = Vec::new();
    for name in ["first", "second", "third"] {
        let (_, head) = fixture.task("same.txt", name, name).await;
        tasks.push(joining(&head, name));
    }
    let combined = fixture.git.combine(&fixture.main(), &tasks).await.unwrap();
    assert_eq!(combined.outcomes.len(), 3);
    let joined = combined
        .outcomes
        .iter()
        .filter(|outcome| **outcome == JoinOutcome::Joined);
    assert_eq!(joined.count(), 1);
}

#[tokio::test]
async fn a_merge_program_from_the_project_settings_never_runs() {
    let fixture = Fixture::new();
    let marker = fixture.repo.with_file_name("ran");
    git(
        &fixture.repo,
        &[
            "config",
            "merge.own.driver",
            &format!("echo ran > '{}'; true", marker.display()),
        ],
    );
    commit(
        &fixture.repo,
        ".gitattributes",
        "shared.txt merge=own\n",
        "rules",
    );
    let one = fixture.task("shared.txt", "1\ntwo\nthree\n", "one").await;
    let two = fixture.task("shared.txt", "2\ntwo\nthree\n", "two").await;
    let combined = fixture
        .git
        .combine(
            &fixture.main(),
            &[joining(&one.1, "Merge one"), joining(&two.1, "Merge two")],
        )
        .await
        .unwrap();
    assert!(matches!(combined.outcomes[1], JoinOutcome::Conflicts(_)));
    assert!(!marker.exists());
}

#[tokio::test]
async fn a_file_that_the_target_branch_never_merges_by_line_is_a_conflict() {
    let fixture = Fixture::new();
    commit(
        &fixture.repo,
        "x.lock",
        "1\n2\n3\n4\n5\n6\n7\n8\n9\n",
        "lock",
    );
    commit(&fixture.repo, ".gitattributes", "x.lock -merge\n", "rules");
    let top = fixture
        .task("x.lock", "top\n2\n3\n4\n5\n6\n7\n8\n9\n", "top")
        .await;
    let end = fixture
        .task("x.lock", "1\n2\n3\n4\n5\n6\n7\n8\nend\n", "end")
        .await;

    let combined = fixture
        .git
        .combine(
            &fixture.main(),
            &[joining(&top.1, "Merge top"), joining(&end.1, "Merge end")],
        )
        .await
        .unwrap();

    assert_eq!(
        combined.outcomes,
        [
            JoinOutcome::Joined,
            JoinOutcome::Conflicts(vec!["x.lock".to_owned()]),
        ]
    );
}

#[cfg(unix)]
fn with_a_git_that_cannot_read_rules_from_a_commit(test: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    const INSIDE: &str = "CREWDECK_TEST_WITH_OLDER_GIT";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let tools = tempfile::tempdir().unwrap();
    let older = tools.path().join("git");
    fs::write(
        &older,
        "#!/bin/sh\ncase \"$1\" in\n--attr-source*) shift; set -- --unknown-to-this-git \"$@\" ;;\nesac\nexec \"$CREWDECK_TEST_GIT\" \"$@\"\n",
    )
    .unwrap();
    fs::set_permissions(&older, fs::Permissions::from_mode(0o755)).unwrap();
    let folders = std::iter::once(tools.path().to_path_buf()).chain(std::env::split_paths(&path));
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("PATH", std::env::join_paths(folders).unwrap())
        .env("CREWDECK_TEST_GIT", real)
        .env(INSIDE, "yes")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}{errors}");
    assert!(text.contains("1 passed"), "{text}{errors}");
    false
}

#[cfg(unix)]
#[tokio::test]
async fn a_git_that_cannot_read_rules_from_a_commit_joins_nothing() {
    if !with_a_git_that_cannot_read_rules_from_a_commit(
        "a_git_that_cannot_read_rules_from_a_commit_joins_nothing",
    ) {
        return;
    }
    let fixture = Fixture::new();
    let one = fixture.task("one.txt", "one\n", "add one").await;
    let two = fixture.task("two.txt", "two\n", "add two").await;

    let error = fixture
        .git
        .combine(
            &fixture.main(),
            &[joining(&one.1, "Merge one"), joining(&two.1, "Merge two")],
        )
        .await
        .unwrap_err();

    assert!(matches!(error, Error::JoiningUnsupported), "{error}");
}

#[tokio::test]
async fn joining_without_a_configured_name_uses_crewdeck_as_the_author() {
    let fixture = Fixture::new();
    let one = fixture.task("one.txt", "one\n", "add one").await;
    git(&fixture.repo, &["config", "user.name", ""]);
    let combined = fixture
        .git
        .combine(&fixture.main(), &[joining(&one.1, "Merge one")])
        .await
        .unwrap();
    assert_eq!(
        git(
            &fixture.repo,
            &["log", "-1", "--format=%an|%ae", &combined.head]
        ),
        "crewdeck|crewdeck@localhost"
    );
}

#[tokio::test]
async fn landing_a_batch_moves_the_target_once_and_updates_its_checkout() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let (tasks, head) = fixture.two_joined().await;

    let report = fixture.git.land_batch(&tasks, &head, &base).await.unwrap();

    assert_eq!(
        (report.base_before, report.base_after),
        (base, head.clone())
    );
    assert_eq!(fixture.main(), head);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");
    assert!(fixture.repo.join("one.txt").exists() && fixture.repo.join("two.txt").exists());
    for (worktree, _) in &tasks {
        assert!(fixture.git.inspect(worktree).await.unwrap().landed);
    }
}

#[tokio::test]
async fn a_batch_lands_nothing_when_one_task_moved() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let (tasks, head) = fixture.two_joined().await;
    let moved = commit(&tasks[1].0.path, "more.txt", "more\n", "more");

    let error = fixture
        .git
        .land_batch(&tasks, &head, &base)
        .await
        .unwrap_err();

    assert!(matches!(error, Error::HeadMoved { actual, .. } if actual == moved));
    assert_eq!(fixture.main(), base);
}

#[tokio::test]
async fn a_batch_lands_nothing_when_the_target_moved() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let (tasks, head) = fixture.two_joined().await;
    let moved = commit(&fixture.repo, "own.txt", "own\n", "own work");

    let error = fixture
        .git
        .land_batch(&tasks, &head, &base)
        .await
        .unwrap_err();

    assert!(matches!(error, Error::BaseMoved { .. }));
    assert_eq!(fixture.main(), moved);
}

#[tokio::test]
async fn a_batch_never_lands_a_combined_commit_that_misses_a_task() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let (mut tasks, head) = fixture.two_joined().await;
    tasks[1].1 = commit(&tasks[1].0.path, "more.txt", "more\n", "more");

    let error = fixture
        .git
        .land_batch(&tasks, &head, &base)
        .await
        .unwrap_err();

    assert!(matches!(error, Error::Invalid(_)));
    assert_eq!(fixture.main(), base);
}

#[tokio::test]
async fn a_kept_batch_survives_pruning_until_it_is_released() {
    let fixture = Fixture::new();
    let (_tasks, head) = fixture.two_joined().await;
    fixture.git.keep_batch(&head).await.unwrap();
    git(&fixture.repo, &["prune", "--expire=now"]);
    assert_eq!(git(&fixture.repo, &["cat-file", "-t", &head]), "commit");

    fixture.git.release_batch(&head).await.unwrap();
    fixture.git.release_batch(&head).await.unwrap();
    assert_eq!(
        git(&fixture.repo, &["for-each-ref", "refs/crewdeck/batches/"]),
        ""
    );
}

#[tokio::test]
async fn the_commits_of_a_task_are_listed_oldest_first() {
    let fixture = Fixture::new();
    let (worktree, first) = fixture.task("one.txt", "one\n", "add one").await;
    let second = commit(&worktree.path, "one.txt", "two\n", "change one");
    let commits = fixture.git.commits(&fixture.main(), &second).await.unwrap();
    let found = commits
        .iter()
        .map(|commit| (commit.id.as_str(), commit.subject.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [(first.as_str(), "add one"), (second.as_str(), "change one")]
    );
}

#[tokio::test]
async fn squashing_tasks_together_gives_one_commit_for_each_and_every_state_in_between() {
    let fixture = Fixture::new();
    let base = fixture.main();
    let (worktree, _) = fixture.task("one.txt", "one\n", "start one").await;
    let one = commit(&worktree.path, "more.txt", "more\n", "finish one");
    let stacked = commit(&worktree.path, "stacked.txt", "stacked\n", "on top of one");
    let (_, two) = fixture.task("two.txt", "two\n", "add two").await;

    let combined = fixture
        .git
        .combine_squashed(
            &base,
            &[
                joining(&one, "Squash one"),
                joining(&stacked, "Squash stacked"),
                joining(&two, "Squash two"),
            ],
        )
        .await
        .unwrap();

    assert_eq!(combined.outcomes, vec![JoinOutcome::Joined; 3]);
    assert_eq!(
        git(
            &fixture.repo,
            &[
                "log",
                "--reverse",
                "--format=%s",
                &format!("{base}..{}", combined.head)
            ]
        ),
        "Squash one\nSquash stacked\nSquash two"
    );
    let head = &combined.head;
    for (state, same) in [
        (format!("{head}~3"), &base),
        (format!("{head}~2"), &one),
        (format!("{head}~1"), &stacked),
    ] {
        assert!(
            fixture.git.has_same_files(&state, same).await.unwrap(),
            "{state}"
        );
        assert!(!fixture.git.has_same_files(head, same).await.unwrap());
    }
    assert!(fixture.git.builds_on(&stacked, &one).await.unwrap());
    assert!(!fixture.git.builds_on(&one, &stacked).await.unwrap());
}

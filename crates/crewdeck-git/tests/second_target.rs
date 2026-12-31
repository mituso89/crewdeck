#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{
    Error, Git, SecondCommit, SecondCommitMade, SecondFix, SecondTarget, SecondWork, TaskWorktree,
};
use crewdeck_types::TaskId;
use tempfile::TempDir;

const SECOND: &str = "test/integration";
const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\n";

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

fn with(changes: &[(&str, &str)]) -> String {
    changes
        .iter()
        .fold(LINES.to_owned(), |text, (old, new)| text.replace(old, new))
}

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    others: PathBuf,
    git: Git,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let origin = temp.path().join("origin.git");
        let repo = temp.path().join("repo");
        let others = temp.path().join("others");
        git(
            temp.path(),
            &[
                "init",
                "-q",
                "--bare",
                "-b",
                "dev",
                origin.to_str().unwrap(),
            ],
        );
        for dir in [&repo, &others] {
            git(
                temp.path(),
                &[
                    "clone",
                    "-q",
                    origin.to_str().unwrap(),
                    dir.to_str().unwrap(),
                ],
            );
            git(dir, &["config", "user.name", "Mona Tester"]);
            git(dir, &["config", "user.email", "mona@example.test"]);
            git(dir, &["config", "core.autocrlf", "false"]);
        }
        git(&repo, &["switch", "-q", "-c", "dev"]);
        commit(&repo, "shared.txt", LINES, "initial");
        git(
            &repo,
            &["push", "-q", "origin", "dev", "dev:test/integration"],
        );
        git(&others, &["fetch", "-q"]);
        Self {
            git: Git::new(repo.clone(), temp.path().join("worktrees")),
            repo,
            others,
            _temp: temp,
        }
    }

    fn change_on(&self, branch: &str, file: &str, content: &str) -> String {
        git(&self.others, &["fetch", "-q"]);
        git(
            &self.others,
            &["switch", "-q", "--detach", &format!("origin/{branch}")],
        );
        let made = commit(&self.others, file, content, "work of others");
        git(
            &self.others,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{branch}")],
        );
        made
    }

    fn squash_into_second(&self, commit: &str) {
        git(
            &self.repo,
            &["push", "-q", "origin", &format!("{commit}:refs/heads/sent")],
        );
        git(&self.others, &["fetch", "-q"]);
        git(
            &self.others,
            &["switch", "-q", "--detach", &format!("origin/{SECOND}")],
        );
        git(&self.others, &["merge", "-q", "--squash", "origin/sent"]);
        git(&self.others, &["commit", "-q", "-m", "squashed"]);
        git(
            &self.others,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{SECOND}")],
        );
    }

    async fn task(&self, content: &str) -> (TaskWorktree, String) {
        git(&self.repo, &["pull", "-q", "origin", "dev"]);
        let worktree = self
            .git
            .create_worktree(TaskId::new(), "dev")
            .await
            .unwrap();
        let head = commit(&worktree.path, "shared.txt", content, "fix");
        (worktree, head)
    }

    async fn work(&self, wanted: &SecondTarget<'_>) -> SecondWork {
        self.git.second_work(wanted).await.unwrap()
    }

    async fn ready(&self, wanted: &SecondTarget<'_>) -> SecondCommit {
        match self.work(wanted).await {
            SecondWork::Ready(ready) => ready,
            other => panic!("not ready: {other:?}"),
        }
    }

    async fn conflict(&self, wanted: &SecondTarget<'_>) -> SecondFix {
        match self.work(wanted).await {
            SecondWork::Conflict(fix) => fix,
            other => panic!("no conflict: {other:?}"),
        }
    }

    fn text_at(&self, commit: &str) -> String {
        format!(
            "{}\n",
            git(&self.repo, &["show", &format!("{commit}:shared.txt")])
        )
    }

    fn solve(&self, worktree: &TaskWorktree, fix: &SecondFix, content: &str) -> String {
        let dir = &worktree.path;
        git(
            dir,
            &["switch", "-q", "--no-track", "-c", &fix.branch, &fix.target],
        );
        let picked = Command::new("git")
            .current_dir(dir)
            .args(["cherry-pick", &fix.own_change])
            .output()
            .unwrap();
        assert!(!picked.status.success());
        fs::write(dir.join("shared.txt"), content).unwrap();
        git(dir, &["add", "shared.txt"]);
        git(
            dir,
            &["-c", "core.editor=true", "cherry-pick", "--continue"],
        );
        let solved = git(dir, &["rev-parse", "HEAD"]);
        git(dir, &["switch", "-q", &fix.task_branch]);
        solved
    }
}

fn wanted<'a>(worktree: &TaskWorktree, head: &'a str) -> SecondTarget<'a> {
    SecondTarget {
        task_id: worktree.task_id,
        first: "dev",
        second: SECOND,
        head,
        delivered: None,
        on_own_branch: false,
        message: "Fix the login (DE-1)",
    }
}

#[tokio::test]
async fn the_task_branch_goes_to_the_second_target_while_it_fits() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, "other.txt", "other\n");
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;

    let ready = fixture.ready(&wanted(&worktree, &head)).await;

    assert_eq!(ready.head, head);
    assert_eq!(ready.made, SecondCommitMade::TaskBranch);
}

#[tokio::test]
async fn a_conflict_with_work_of_others_gives_a_commit_with_only_the_task_change() {
    let fixture = Fixture::new();
    fixture.change_on("dev", "shared.txt", &with(&[("eight", "eight on dev")]));
    let target = fixture.change_on(SECOND, "shared.txt", &with(&[("eight", "eight in test")]));
    let (worktree, head) = fixture
        .task(&with(&[("eight", "eight on dev"), ("two", "TWO")]))
        .await;
    let wanted = wanted(&worktree, &head);

    let ready = fixture.ready(&wanted).await;

    assert_eq!(ready.made, SecondCommitMade::OwnChange);
    assert_eq!(ready.target, target);
    assert_eq!(
        fixture.text_at(&ready.head),
        with(&[("eight", "eight in test"), ("two", "TWO")])
    );
    assert_eq!(
        git(
            &fixture.repo,
            &["log", "-1", "--format=%P|%s|%an", &ready.head]
        ),
        format!("{target}|Fix the login (DE-1)|Mona Tester")
    );
    assert_eq!(git(&worktree.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&worktree.path, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn the_prepared_commit_stays_while_the_second_target_moves_without_a_conflict() {
    let fixture = Fixture::new();
    fixture.change_on("dev", "shared.txt", &with(&[("eight", "eight on dev")]));
    fixture.change_on(SECOND, "shared.txt", &with(&[("eight", "eight in test")]));
    let (worktree, head) = fixture
        .task(&with(&[("eight", "eight on dev"), ("two", "TWO")]))
        .await;
    let wanted = wanted(&worktree, &head);
    let first = fixture.ready(&wanted).await;

    let moved = fixture.change_on(SECOND, "other.txt", "other\n");
    let second = fixture.ready(&wanted).await;
    assert_eq!(second.head, first.head);
    assert_eq!(second.target, moved);

    fixture.change_on(
        SECOND,
        "shared.txt",
        &with(&[("eight", "eight in test"), ("two", "two in test")]),
    );
    assert_eq!(fixture.conflict(&wanted).await.files, ["shared.txt"]);
}

#[tokio::test]
async fn a_second_target_that_was_reset_never_gets_its_old_commits_back() {
    let fixture = Fixture::new();
    fixture.change_on("dev", "shared.txt", &with(&[("eight", "eight on dev")]));
    fixture.change_on(SECOND, "shared.txt", &with(&[("eight", "eight in test")]));
    fixture.change_on(SECOND, "dropped.txt", "dropped\n");
    let (worktree, head) = fixture
        .task(&with(&[("eight", "eight on dev"), ("two", "TWO")]))
        .await;
    let wanted = wanted(&worktree, &head);
    let first = fixture.ready(&wanted).await;

    git(
        &fixture.others,
        &[
            "push",
            "-q",
            "--force",
            "origin",
            &format!("HEAD~1:refs/heads/{SECOND}"),
        ],
    );
    let second = fixture.ready(&wanted).await;

    assert_ne!(second.head, first.head);
    assert!(!git(&fixture.repo, &["ls-tree", "--name-only", &second.head]).contains("dropped"));
}

#[tokio::test]
async fn a_real_conflict_is_solved_on_a_branch_of_its_own() {
    let fixture = Fixture::new();
    let target = fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let wanted = wanted(&worktree, &head);

    let fix = fixture.conflict(&wanted).await;
    assert_eq!(fix.files, ["shared.txt"]);
    assert_eq!(fix.target, target);
    assert_eq!(fix, fixture.conflict(&wanted).await);

    let solved = fixture.solve(&worktree, &fix, &with(&[("two", "TWO in test")]));
    let ready = fixture.ready(&wanted).await;
    assert_eq!(ready.head, solved);
    assert_eq!(ready.made, SecondCommitMade::ByCrewmate);
    assert_eq!(git(&worktree.path, &["rev-parse", "HEAD"]), head);
    let opened = fixture.git.open_worktree(worktree.task_id).await.unwrap();
    assert_eq!(fixture.git.inspect(&opened).await.unwrap().head, head);
}

#[tokio::test]
async fn a_solved_branch_that_merged_other_work_in_is_not_used() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let wanted = wanted(&worktree, &head);
    let fix = fixture.conflict(&wanted).await;
    let dir = &worktree.path;
    git(
        dir,
        &["switch", "-q", "--no-track", "-c", &fix.branch, &fix.target],
    );
    git(dir, &["merge", "-q", "-s", "ours", "-m", "merged", &head]);
    git(dir, &["switch", "-q", &fix.task_branch]);

    assert!(matches!(
        fixture.work(&wanted).await,
        SecondWork::Conflict(_)
    ));
}

#[tokio::test]
async fn newer_work_after_a_merge_keeps_what_it_takes_back() {
    let fixture = Fixture::new();
    let (worktree, delivered) = fixture
        .task(&with(&[("two", "TWO"), ("eight", "EIGHT")]))
        .await;
    fixture.squash_into_second(&delivered);
    let head = commit(
        &worktree.path,
        "shared.txt",
        &with(&[("eight", "EIGHT")]),
        "take two back",
    );
    let wanted = SecondTarget {
        delivered: Some(&delivered),
        ..wanted(&worktree, &head)
    };

    let ready = fixture.ready(&wanted).await;

    assert_eq!(ready.made, SecondCommitMade::OwnChange);
    assert_eq!(fixture.text_at(&ready.head), with(&[("eight", "EIGHT")]));
}

#[tokio::test]
async fn merging_the_first_target_in_is_not_new_work_for_the_second() {
    let fixture = Fixture::new();
    let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
    fixture.squash_into_second(&delivered);
    fixture.change_on("dev", "shared.txt", &with(&[("eight", "eight on dev")]));
    git(&worktree.path, &["fetch", "-q", "origin", "dev"]);
    git(
        &worktree.path,
        &["merge", "-q", "-m", "take dev in", "FETCH_HEAD"],
    );
    let head = git(&worktree.path, &["rev-parse", "HEAD"]);
    let after_merge = SecondTarget {
        delivered: Some(&delivered),
        ..wanted(&worktree, &head)
    };
    assert_eq!(fixture.work(&after_merge).await, SecondWork::NothingNew);
    assert!(
        !fixture
            .git
            .has_new_work_for_second(&after_merge)
            .await
            .unwrap()
    );

    let head = commit(
        &worktree.path,
        "shared.txt",
        &with(&[("two", "TWO!"), ("eight", "eight on dev")]),
        "more",
    );
    let more = SecondTarget {
        head: &head,
        ..after_merge
    };
    assert!(fixture.git.has_new_work_for_second(&more).await.unwrap());
    let ready = fixture.ready(&more).await;
    assert_eq!(fixture.text_at(&ready.head), with(&[("two", "TWO!")]));
}

#[tokio::test]
async fn the_separate_branch_is_replaced_only_when_crewdeck_pushed_it() {
    let fixture = Fixture::new();
    let (worktree, first) = fixture.task(&with(&[("two", "TWO")])).await;
    let second = git(
        &fixture.repo,
        &[
            "commit-tree",
            "-p",
            "dev",
            "-m",
            "again",
            &format!("{first}^{{tree}}"),
        ],
    );
    let task_id = worktree.task_id;
    let branch = Git::second_branch_name(task_id);
    let on_origin = || {
        git(
            &fixture.repo,
            &["ls-remote", "origin", &format!("refs/heads/{branch}")],
        )
    };

    fixture
        .git
        .push_second_branch(task_id, &first)
        .await
        .unwrap();
    assert!(on_origin().starts_with(&first));
    fixture
        .git
        .push_second_branch(task_id, &second)
        .await
        .unwrap();
    assert!(on_origin().starts_with(&second));

    let foreign = fixture.change_on(&branch, "foreign.txt", "foreign\n");
    let refused = fixture.git.push_second_branch(task_id, &first).await;
    assert!(matches!(refused, Err(Error::SecondBranchChanged { .. })));
    assert!(on_origin().starts_with(&foreign));
}

#[tokio::test]
async fn forgetting_the_second_target_removes_only_its_own_refs() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let wanted = wanted(&worktree, &head);
    let fix = fixture.conflict(&wanted).await;
    let before = git(&fixture.repo, &["for-each-ref", "refs/heads"]);
    let solved = fixture.solve(&worktree, &fix, &with(&[("two", "TWO in test")]));
    fixture
        .git
        .push_second_branch(worktree.task_id, &solved)
        .await
        .unwrap();

    fixture
        .git
        .forget_second_target(worktree.task_id)
        .await
        .unwrap();

    assert_eq!(git(&fixture.repo, &["for-each-ref", "refs/heads"]), before);
    assert_eq!(
        git(&fixture.repo, &["for-each-ref", "refs/crewdeck/second"]),
        ""
    );
}

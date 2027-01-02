#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{
    Delivered, Error, Git, SecondCommit, SecondCommitMade, SecondFix, SecondTarget, SecondWork,
    TaskWorktree,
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
        self.on_second(&[
            &["merge", "-q", "--squash", "origin/sent"],
            &["commit", "-q", "-m", "squashed"],
        ]);
    }

    fn drop_last_from_second(&self) {
        git(&self.others, &["fetch", "-q"]);
        let before = format!("origin/{SECOND}~1:refs/heads/{SECOND}");
        git(&self.others, &["push", "-q", "--force", "origin", &before]);
    }

    fn merge_into_second(&self, commit: &str) {
        git(
            &self.repo,
            &["push", "-q", "origin", &format!("{commit}:refs/heads/sent")],
        );
        self.on_second(&[&["merge", "-q", "--no-ff", "-m", "merged", "origin/sent"]]);
    }

    fn on_second(&self, commands: &[&[&str]]) {
        git(&self.others, &["fetch", "-q"]);
        git(
            &self.others,
            &["switch", "-q", "--detach", &format!("origin/{SECOND}")],
        );
        for args in commands {
            git(&self.others, args);
        }
        git(
            &self.others,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{SECOND}")],
        );
    }

    fn take_dev_in(&self, worktree: &TaskWorktree, solved: &str) -> String {
        let dir = &worktree.path;
        git(dir, &["fetch", "-q", "origin", "dev"]);
        let merged = Command::new("git")
            .current_dir(dir)
            .args(["merge", "-q", "-m", "take dev in", "FETCH_HEAD"])
            .output()
            .unwrap();
        assert!(!merged.status.success());
        commit(dir, "shared.txt", solved, "take dev in")
    }

    async fn is_new(&self, wanted: &SecondTarget<'_>) -> bool {
        self.git.has_new_work_for_second(wanted).await.unwrap()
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
            &["-c", "core.editor=true", "commit", "-q", "--allow-empty"],
        );
        let solved = git(dir, &["rev-parse", "HEAD"]);
        git(dir, &["switch", "-q", &fix.task_branch]);
        solved
    }
}

fn taken(commit: &str) -> Delivered<'_> {
    Delivered {
        task_head: commit,
        commit,
        tester_confirmed: true,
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
        refused: None,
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
        delivered: Some(taken(&delivered)),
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
        delivered: Some(taken(&delivered)),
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
async fn every_solution_of_a_conflict_with_the_first_target_is_new_work() {
    let beside = |two: &str| with(&[("two", &format!("{two}\ndevline"))]);
    for (case, solution) in [
        ("drops the line of dev", with(&[("two", "TWO")])),
        ("keeps the line of dev", beside("TWO")),
    ] {
        let fixture = Fixture::new();
        let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
        fixture.squash_into_second(&delivered);
        fixture.change_on("dev", "shared.txt", &beside("two"));
        let head = fixture.take_dev_in(&worktree, &solution);
        let next = SecondTarget {
            delivered: Some(taken(&delivered)),
            ..wanted(&worktree, &head)
        };
        assert!(fixture.is_new(&next).await, "{case}");
        let fix = fixture.conflict(&next).await;

        git(
            &worktree.path,
            &["branch", "--no-track", &fix.branch, &fix.target],
        );
        let work = fixture.work(&next).await;
        assert!(
            matches!(work, SecondWork::NothingToAdd(_)),
            "{case}: {work:?}"
        );
        assert!(fixture.is_new(&next).await, "{case}");
    }
}

#[cfg(unix)]
fn with_a_git_that_does_not_know(option: &str, test: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    const INSIDE: &str = "CREWDECK_TEST_OLDER_GIT";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|program| program.is_file())
        .unwrap();
    let tools = tempfile::tempdir().unwrap();
    let older = tools.path().join("git");
    fs::write(
        &older,
        format!("#!/bin/sh\nfor word in \"$@\"; do\ncase \"$word\" in\n{option}*) echo \"error: unknown option\" >&2; exit 129 ;;\nesac\ndone\nexec \"$CREWDECK_TEST_GIT\" \"$@\"\n"),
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
async fn delivered_work_is_still_seen_by_a_git_that_cannot_pick_a_winner() {
    if !with_a_git_that_does_not_know(
        "--strategy-option",
        "delivered_work_is_still_seen_by_a_git_that_cannot_pick_a_winner",
    ) {
        return;
    }
    let fixture = Fixture::new();
    let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
    fixture.squash_into_second(&delivered);
    let later = with(&[("two", "TWO and later work")]);
    fixture.change_on(SECOND, "shared.txt", &later);
    let unanswered = SecondTarget {
        delivered: Some(Delivered {
            tester_confirmed: false,
            ..taken(&delivered)
        }),
        ..wanted(&worktree, &delivered)
    };
    assert_eq!(fixture.work(&unanswered).await, SecondWork::NothingNew);
}

#[cfg(unix)]
#[tokio::test]
async fn a_git_that_is_too_old_for_a_second_target_is_named_as_the_reason() {
    if !with_a_git_that_does_not_know(
        "--attr-source",
        "a_git_that_is_too_old_for_a_second_target_is_named_as_the_reason",
    ) {
        return;
    }
    let fixture = Fixture::new();
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let first_round = wanted(&worktree, &head);
    let next_round = SecondTarget {
        delivered: Some(taken(&head)),
        ..first_round
    };
    for wanted in [first_round, next_round] {
        let error = fixture.git.second_work(&wanted).await.unwrap_err();
        assert!(matches!(error, Error::SecondTargetUnsupported), "{error}");
    }
    let error = fixture.git.has_new_work_for_second(&next_round).await;
    assert!(matches!(error, Err(Error::SecondTargetUnsupported)));
}

#[tokio::test]
async fn an_empty_solution_is_no_proof_that_the_second_target_has_the_change() {
    let in_test = with(&[("two", "two in test")]);
    for skipped in [false, true] {
        let fixture = Fixture::new();
        fixture.change_on(SECOND, "shared.txt", &in_test);
        let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
        let wanted = wanted(&worktree, &head);
        let fix = fixture.conflict(&wanted).await;
        let empty = if skipped {
            git(
                &worktree.path,
                &["branch", "--no-track", &fix.branch, &fix.target],
            );
            fix.target.clone()
        } else {
            fixture.solve(&worktree, &fix, &in_test)
        };

        let SecondWork::NothingToAdd(offered) = fixture.work(&wanted).await else {
            panic!("an empty solution adds nothing");
        };
        assert_eq!(offered.head, empty);
        assert_eq!(offered.made, SecondCommitMade::ByCrewmate);
        assert!(fixture.is_new(&wanted).await, "the tester has not seen it");

        git(&worktree.path, &["switch", "-q", &fix.branch]);
        let right = with(&[("two", "TWO in test")]);
        let solved = commit(&worktree.path, "shared.txt", &right, "now with the change");
        git(&worktree.path, &["switch", "-q", &fix.task_branch]);
        assert_eq!(fixture.ready(&wanted).await.head, solved);
    }
}

#[tokio::test]
async fn a_change_that_someone_else_put_into_the_second_target_was_not_tested() {
    let fixture = Fixture::new();
    let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
    let both = with(&[("two", "TWO"), ("eight", "EIGHT")]);
    fixture.change_on(SECOND, "shared.txt", &with(&[("two", "TWO")]));
    let first_round = wanted(&worktree, &delivered);
    let SecondWork::NothingToAdd(offered) = fixture.work(&first_round).await else {
        panic!("the second target has the change");
    };
    assert_ne!(offered.made, SecondCommitMade::ByCrewmate);
    assert!(fixture.is_new(&first_round).await);

    fixture.change_on(SECOND, "shared.txt", &both);
    let head = commit(&worktree.path, "shared.txt", &both, "more");
    let next = SecondTarget {
        delivered: Some(taken(&delivered)),
        ..wanted(&worktree, &head)
    };
    assert!(matches!(
        fixture.work(&next).await,
        SecondWork::NothingToAdd(_)
    ));
    assert!(fixture.is_new(&next).await);
}

#[tokio::test]
async fn a_solution_that_differs_outside_the_conflict_counts_as_delivered_until_it_leaves() {
    for squashed in [true, false] {
        let case = format!("squashed: {squashed}");
        let fixture = Fixture::new();
        fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
        fixture.change_on(SECOND, "0041_other.sql", "other\n");
        let (worktree, _) = fixture.task(&with(&[("two", "TWO")])).await;
        let dir = &worktree.path;
        let delivered = commit(dir, "0041_mine.sql", "mine\n", "add a migration");
        let fix = fixture.conflict(&wanted(&worktree, &delivered)).await;
        fixture.solve(&worktree, &fix, &with(&[("two", "TWO")]));
        git(dir, &["switch", "-q", &fix.branch]);
        git(dir, &["mv", "0041_mine.sql", "0042_mine.sql"]);
        git(dir, &["commit", "-q", "-m", "use a free number"]);
        let solved = git(dir, &["rev-parse", "HEAD"]);
        git(dir, &["switch", "-q", &fix.task_branch]);
        if squashed {
            fixture.squash_into_second(&solved);
        } else {
            fixture.merge_into_second(&solved);
        }
        let unanswered = SecondTarget {
            delivered: Some(Delivered {
                task_head: &delivered,
                commit: &solved,
                tester_confirmed: false,
            }),
            ..wanted(&worktree, &delivered)
        };
        let head = commit(dir, "more.txt", "more\n", "more");
        let next = SecondTarget {
            head: &head,
            ..unanswered
        };
        for edited_later in [false, true] {
            if edited_later {
                fixture.change_on(SECOND, "0042_mine.sql", "mine, edited there\n");
            }
            assert_eq!(
                fixture.work(&unanswered).await,
                SecondWork::NothingNew,
                "{case}, edited later: {edited_later}"
            );
            let ready = fixture.ready(&next).await;
            let files = git(
                &fixture.repo,
                &["ls-tree", "--name-only", &ready.head, "--", "."],
            );
            assert_eq!(
                files.lines().collect::<Vec<_>>(),
                ["0041_other.sql", "0042_mine.sql", "more.txt", "shared.txt"],
                "{case}, edited later: {edited_later}"
            );
        }
        fixture.drop_last_from_second();

        let revert: &[&str] = if squashed {
            &["revert", "--no-edit", "HEAD"]
        } else {
            &["revert", "--no-edit", "-m", "1", "HEAD"]
        };
        fixture.on_second(&[revert]);
        let gone = fixture.conflict(&next).await;
        assert_eq!(gone.files, ["shared.txt"], "{case}");
    }
}

#[tokio::test]
async fn work_that_left_the_second_target_is_prepared_again_as_a_whole() {
    for squashed in [true, false] {
        for reverted in [true, false] {
            let fixture = Fixture::new();
            fixture.change_on(SECOND, "other.txt", "other\n");
            let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
            if squashed {
                fixture.squash_into_second(&delivered);
            } else {
                fixture.merge_into_second(&delivered);
            }
            let unanswered = SecondTarget {
                delivered: Some(Delivered {
                    tester_confirmed: false,
                    ..taken(&delivered)
                }),
                ..wanted(&worktree, &delivered)
            };
            assert_eq!(fixture.work(&unanswered).await, SecondWork::NothingNew);
            let whole = with(&[("two", "TWO"), ("eight", "EIGHT")]);
            let head = commit(&worktree.path, "shared.txt", &whole, "fix it");
            let wanted = SecondTarget {
                delivered: Some(taken(&delivered)),
                ..wanted(&worktree, &head)
            };
            let normal = fixture.ready(&wanted).await;

            match (reverted, squashed) {
                (true, true) => fixture.on_second(&[&["revert", "--no-edit", "HEAD"]]),
                (true, false) => fixture.on_second(&[&["revert", "--no-edit", "-m", "1", "HEAD"]]),
                (false, _) => fixture.drop_last_from_second(),
            }
            let again = fixture.ready(&wanted).await;

            let case = format!("squashed: {squashed}, reverted: {reverted}");
            assert_eq!(again.made, SecondCommitMade::OwnChange, "{case}");
            assert_ne!(again.head, normal.head, "{case}");
            assert_eq!(fixture.text_at(&again.head), whole, "{case}");
            assert_eq!(
                git(&fixture.repo, &["rev-parse", &format!("{}^", again.head)]),
                again.target,
                "{case}"
            );
            let same = fixture.ready(&unanswered).await;
            assert_eq!(
                fixture.text_at(&same.head),
                with(&[("two", "TWO")]),
                "{case}"
            );
            let answered = SecondTarget {
                delivered: Some(taken(&delivered)),
                ..unanswered
            };
            assert_eq!(fixture.work(&answered).await, SecondWork::NothingNew);
            assert!(!fixture.is_new(&answered).await, "{case}");
        }
    }
}

#[tokio::test]
async fn a_solution_that_left_the_second_target_is_asked_for_again() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
    let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
    let fix = fixture.conflict(&wanted(&worktree, &delivered)).await;
    let solved = fixture.solve(&worktree, &fix, &with(&[("two", "TWO in test")]));
    fixture.squash_into_second(&solved);
    let head = commit(&worktree.path, "more.txt", "more\n", "more");
    let next = SecondTarget {
        delivered: Some(Delivered {
            commit: &solved,
            ..taken(&delivered)
        }),
        ..wanted(&worktree, &head)
    };
    let ready = fixture.ready(&next).await;
    assert_eq!(
        fixture.text_at(&ready.head),
        with(&[("two", "TWO in test")])
    );

    fixture.drop_last_from_second();

    assert_eq!(fixture.conflict(&next).await.files, ["shared.txt"]);
}

#[tokio::test]
async fn work_that_partly_left_is_gone_although_later_work_changed_the_rest() {
    let fixture = Fixture::new();
    let whole = with(&[("two", "TWO"), ("eight", "EIGHT")]);
    let (worktree, delivered) = fixture.task(&whole).await;
    fixture.squash_into_second(&delivered);
    fixture.change_on(
        SECOND,
        "shared.txt",
        &with(&[("two", "TWO and later work")]),
    );
    let head = commit(&worktree.path, "more.txt", "more\n", "more");
    let next = SecondTarget {
        delivered: Some(taken(&delivered)),
        ..wanted(&worktree, &head)
    };
    assert_eq!(
        fixture.conflict(&next).await.files,
        ["shared.txt"],
        "the change of line eight must not be left out silently"
    );
}

#[tokio::test]
async fn later_work_on_the_same_lines_does_not_bring_delivered_work_back() {
    let fixture = Fixture::new();
    let (worktree, delivered) = fixture.task(&with(&[("two", "TWO")])).await;
    fixture.squash_into_second(&delivered);
    let later = [("two", "TWO and later work")];
    fixture.change_on(SECOND, "shared.txt", &with(&later));
    let head = commit(
        &worktree.path,
        "shared.txt",
        &with(&[("two", "TWO"), ("eight", "EIGHT")]),
        "more",
    );
    let next = SecondTarget {
        delivered: Some(taken(&delivered)),
        ..wanted(&worktree, &head)
    };

    let ready = fixture.ready(&next).await;

    assert_eq!(
        fixture.text_at(&ready.head),
        with(&[later[0], ("eight", "EIGHT")])
    );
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

fn refused<'a>(wanted: &SecondTarget<'a>, commit: &'a str) -> SecondTarget<'a> {
    SecondTarget {
        refused: Some(commit),
        ..*wanted
    }
}

fn parents(repo: &Path, commit: &str) -> String {
    git(repo, &["log", "-1", "--format=%P", commit])
}

#[tokio::test]
async fn a_commit_that_the_host_refuses_moves_once_for_each_tip_of_the_second_target() {
    let fixture = Fixture::new();
    let tip = fixture.change_on(SECOND, "other.txt", "other\n");
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let wanted = wanted(&worktree, &head);
    let elsewhere = refused(&wanted, &tip);
    assert_eq!(fixture.ready(&elsewhere).await.head, head);

    let moved = fixture.ready(&refused(&wanted, &head)).await;
    assert_eq!(moved.made, SecondCommitMade::OwnChange);
    assert_eq!(parents(&fixture.repo, &moved.head), tip);
    assert_eq!(fixture.text_at(&moved.head), with(&[("two", "TWO")]));
    assert_eq!(git(&worktree.path, &["rev-parse", "HEAD"]), head);
    let opened = SecondTarget {
        on_own_branch: true,
        ..wanted
    };
    for again in [
        refused(&wanted, &head),
        opened,
        refused(&opened, &moved.head),
    ] {
        assert_eq!(fixture.ready(&again).await.head, moved.head);
    }

    let tip = fixture.change_on(SECOND, "more.txt", "more\n");
    assert_eq!(fixture.ready(&opened).await.head, moved.head);
    let next = fixture.ready(&refused(&opened, &moved.head)).await;
    assert_eq!(parents(&fixture.repo, &next.head), tip);
    assert_eq!(fixture.ready(&opened).await.head, next.head);
    for own in [&moved.head, &next.head] {
        let is_own = fixture.git.is_own_change_for_second(worktree.task_id, own);
        assert!(is_own.await.unwrap());
    }
}

#[tokio::test]
async fn a_conflict_that_only_the_host_sees_is_joined_on_the_tip() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, ".gitattributes", "shared.txt merge=union\n");
    let tip = fixture.change_on(SECOND, "shared.txt", &format!("{LINES}test\n"));
    let (worktree, head) = fixture.task(&format!("{LINES}task\n")).await;
    let wanted = wanted(&worktree, &head);
    assert_eq!(fixture.ready(&wanted).await.head, head);

    let moved = fixture.ready(&refused(&wanted, &head)).await;

    assert_eq!(parents(&fixture.repo, &moved.head), tip);
    assert_eq!(fixture.text_at(&moved.head), format!("{LINES}test\ntask\n"));
}

#[tokio::test]
async fn a_solution_made_by_hand_moves_to_the_tip_while_it_fits() {
    let fixture = Fixture::new();
    fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two in test")]));
    let (worktree, head) = fixture.task(&with(&[("two", "TWO")])).await;
    let wanted = wanted(&worktree, &head);
    let fix = fixture.conflict(&wanted).await;
    let text = with(&[("two", "TWO in test")]);
    let mut open = fixture.solve(&worktree, &fix, &text);

    for file in ["one.txt", "other.txt"] {
        let tip = fixture.change_on(SECOND, file, "other\n");
        assert_eq!(fixture.ready(&wanted).await.head, open);
        let moved = fixture.ready(&refused(&wanted, &open)).await;
        assert_ne!(moved.head, open);
        assert_eq!(moved.made, SecondCommitMade::ByCrewmate);
        assert_eq!(parents(&fixture.repo, &moved.head), tip);
        assert_eq!(fixture.text_at(&moved.head), text);
        let is_own = fixture
            .git
            .is_own_change_for_second(worktree.task_id, &moved.head);
        assert!(!is_own.await.unwrap(), "it needs a review of its own");
        open = moved.head;
    }

    let tip = fixture.change_on(SECOND, "shared.txt", &with(&[("two", "two again")]));
    let fix = fixture.conflict(&refused(&wanted, &open)).await;
    assert_eq!(fix.target, tip);
    assert_eq!(fix.files, ["shared.txt"]);
}

#[derive(Debug, Clone, Copy)]
enum Landing {
    Merged,
    Squashed,
    FastForwarded,
}

impl Landing {
    const ALL: [Self; 3] = [Self::Merged, Self::Squashed, Self::FastForwarded];

    fn land(self, fixture: &Fixture, commit: &str) {
        match self {
            Self::Merged => fixture.merge_into_second(commit),
            Self::Squashed => fixture.squash_into_second(commit),
            Self::FastForwarded => {
                let to = format!("{commit}:refs/heads/{SECOND}");
                git(&fixture.repo, &["push", "-q", "origin", &to]);
            }
        }
    }

    fn revert(self, fixture: &Fixture, landed: &str) {
        match self {
            Self::Merged => {
                fixture.on_second(&[&["revert", "--no-edit", "-m", "1", landed]]);
            }
            Self::Squashed | Self::FastForwarded => {
                fixture.on_second(&[&["revert", "--no-edit", landed]]);
            }
        }
    }
}

impl Fixture {
    fn second_tip(&self) -> String {
        git(&self.others, &["fetch", "-q"]);
        git(&self.others, &["rev-parse", &format!("origin/{SECOND}")])
    }

    fn rename_on_second(&self, old: &str, new: &str) {
        if let Some((folder, _)) = new.rsplit_once('/') {
            fs::create_dir_all(self.others.join(folder)).unwrap();
        }
        self.on_second(&[&["mv", old, new], &["commit", "-q", "-m", "a better name"]]);
    }

    async fn task_that_adds(&self, files: &[&str]) -> (TaskWorktree, String) {
        git(&self.repo, &["pull", "-q", "origin", "dev"]);
        let worktree = self
            .git
            .create_worktree(TaskId::new(), "dev")
            .await
            .unwrap();
        for (number, file) in files.iter().enumerate() {
            let path = worktree.path.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("file {number}\n{LINES}")).unwrap();
        }
        git(&worktree.path, &["add", "--all"]);
        git(&worktree.path, &["commit", "-q", "-m", "add files"]);
        let head = git(&worktree.path, &["rev-parse", "HEAD"]);
        (worktree, head)
    }

    fn files_at(&self, commit: &str) -> Vec<String> {
        git(&self.repo, &["ls-tree", "-r", "--name-only", commit])
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn untested<'a>(worktree: &TaskWorktree, head: &'a str, delivered: &'a str) -> SecondTarget<'a> {
    SecondTarget {
        delivered: Some(Delivered {
            tester_confirmed: false,
            ..taken(delivered)
        }),
        ..wanted(worktree, head)
    }
}

#[tokio::test]
async fn a_file_that_was_renamed_in_the_second_target_is_not_taken_for_gone() {
    for landing in Landing::ALL {
        let fixture = Fixture::new();
        let (worktree, delivered) = fixture.task_that_adds(&["added.txt"]).await;
        landing.land(&fixture, &delivered);
        fixture.rename_on_second("added.txt", "renamed.txt");
        let same = untested(&worktree, &delivered, &delivered);
        assert_eq!(
            fixture.work(&same).await,
            SecondWork::NothingNew,
            "{landing:?}"
        );
        assert!(!fixture.is_new(&same).await, "{landing:?}");

        let edited = format!("file 0\n{}", with(&[("eight", "EIGHT")]));
        let head = commit(&worktree.path, "added.txt", &edited, "fix it");
        let ready = fixture.ready(&untested(&worktree, &head, &delivered)).await;
        assert_eq!(
            fixture.files_at(&ready.head),
            ["renamed.txt", "shared.txt"],
            "{landing:?}"
        );
        let text = git(
            &fixture.repo,
            &["show", &format!("{}:renamed.txt", ready.head)],
        );
        assert_eq!(text, edited.trim_end(), "{landing:?}");
    }
}

#[tokio::test]
async fn renames_are_followed_through_folders_edits_and_later_names() {
    for landing in Landing::ALL {
        let fixture = Fixture::new();
        let (worktree, delivered) = fixture
            .task_that_adds(&["login/form.txt", "login/page.txt", "notes.txt"])
            .await;
        landing.land(&fixture, &delivered);
        fixture.rename_on_second("login", "sign-in");
        let edited = format!("file 0\n{}", with(&[("two", "TWO and later work")]));
        fixture.change_on(SECOND, "sign-in/form.txt", &edited);
        fixture.rename_on_second("sign-in/form.txt", "sign-in/start/f\u{f6}rm.txt");

        let same = untested(&worktree, &delivered, &delivered);
        assert_eq!(
            fixture.work(&same).await,
            SecondWork::NothingNew,
            "{landing:?}"
        );
    }
}

#[tokio::test]
async fn work_that_was_reverted_is_gone_also_when_a_file_had_a_new_name_or_has_a_twin() {
    for landing in Landing::ALL {
        for renamed in [true, false] {
            let fixture = Fixture::new();
            let (worktree, delivered) = fixture.task_that_adds(&["added.txt"]).await;
            if !matches!(landing, Landing::FastForwarded) {
                fixture.change_on(SECOND, "twin.txt", &format!("file 0\n{LINES}"));
            }
            landing.land(&fixture, &delivered);
            let landed = fixture.second_tip();
            if renamed {
                fixture.rename_on_second("added.txt", "renamed.txt");
                fixture.rename_on_second("renamed.txt", "added.txt");
            }
            landing.revert(&fixture, &landed);

            let case = format!("{landing:?}, renamed: {renamed}");
            let same = untested(&worktree, &delivered, &delivered);
            let again = fixture.ready(&same).await;
            let files = fixture.files_at(&again.head);
            assert!(files.contains(&"added.txt".to_owned()), "{case}: {files:?}");
        }
    }
}

#[tokio::test]
async fn a_renamed_file_does_not_hide_that_another_file_left_the_second_target() {
    for landing in Landing::ALL {
        let fixture = Fixture::new();
        let (worktree, delivered) = fixture.task_that_adds(&["one.txt", "two.txt"]).await;
        landing.land(&fixture, &delivered);
        fixture.rename_on_second("one.txt", "first.txt");
        fixture.on_second(&[
            &["rm", "-q", "two.txt"],
            &["commit", "-q", "-m", "not needed"],
        ]);
        let same = untested(&worktree, &delivered, &delivered);
        let again = fixture.ready(&same).await;
        let files = fixture.files_at(&again.head);
        assert!(
            files.contains(&"two.txt".to_owned()),
            "{landing:?}: {files:?}"
        );
    }
}

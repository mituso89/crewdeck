use std::fs;
use std::time::{Duration, SystemTime};

use crewdeck_git::{DiscardReport, DiscardUncommitted, Error, TaskWorktree};

use crate::support::*;

#[cfg(unix)]
const HOOK: &str = ".git/hooks/reference-transaction";

async fn task_with_file(fixture: &Fixture, name: &str, content: &str) -> TaskWorktree {
    write(&fixture.repo, name, content);
    commit(&fixture.repo, "file");
    let worktree = fixture.task().await;
    let file = fs::File::options()
        .write(true)
        .open(worktree.path.join(name))
        .unwrap();
    let earlier = SystemTime::now() - Duration::from_hours(1);
    file.set_modified(earlier).unwrap();
    git(&worktree.path, &["update-index", "--refresh"]);
    worktree
}

fn add_rule(worktree: &TaskWorktree, rule: &str) {
    write(&worktree.path, ".gitattributes", rule);
    git(&worktree.path, &["add", ".gitattributes"]);
    git(&worktree.path, &["commit", "-q", "-m", "rule"]);
    assert_eq!(git(&worktree.path, &["status", "--porcelain"]), "");
}

async fn discard(fixture: &Fixture, worktree: &TaskWorktree) -> Result<DiscardReport, Error> {
    let head = head(&worktree.path);
    fixture
        .git
        .discard_task(worktree.task_id, &head, DiscardUncommitted::Yes)
        .await
}

fn saved(fixture: &Fixture, report: &DiscardReport, file: &str) -> Vec<u8> {
    let file = format!("{}:{file}", report.saved_head);
    git_output(&fixture.repo, &["show", &file]).stdout
}

async fn assert_discarded(fixture: &Fixture, worktree: &TaskWorktree, file: &str, content: &str) {
    let has_edit = worktree.path.join("other.md").exists();

    let report = discard(fixture, worktree).await.unwrap();

    assert!(!worktree.path.exists());
    assert_eq!(saved(fixture, &report, file), content.as_bytes());
    if has_edit {
        assert_eq!(saved(fixture, &report, "other.md"), b"edit\n");
    }
}

#[tokio::test]
async fn a_file_that_does_not_follow_a_new_line_ending_rule_does_not_stop_a_discard() {
    for edit in [false, true] {
        let fixture = Fixture::new();
        let worktree = task_with_file(&fixture, "lines.txt", "one\r\ntwo\r\n").await;
        add_rule(&worktree, "*.txt text\n");
        if edit {
            write(&worktree.path, "other.md", "edit\n");
        }

        assert_discarded(&fixture, &worktree, "lines.txt", "one\r\ntwo\r\n").await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_that_does_not_follow_a_new_git_lfs_rule_does_not_stop_a_discard() {
    if !with_git_lfs(
        "discards::a_file_that_does_not_follow_a_new_git_lfs_rule_does_not_stop_a_discard",
    ) {
        return;
    }
    for edit in [false, true] {
        let fixture = Fixture::new();
        use_git_lfs(&fixture);
        let worktree = task_with_file(&fixture, "image.bin", "pixels\n").await;
        add_rule(&worktree, "*.bin filter=lfs\n");
        if edit {
            write(&worktree.path, "other.md", "edit\n");
        }

        assert_discarded(&fixture, &worktree, "image.bin", "pixels\n").await;
    }
}

#[tokio::test]
async fn a_file_marked_as_unchanged_does_not_stop_a_discard() {
    for edit in [false, true] {
        let fixture = Fixture::new();
        let worktree = task_with_file(&fixture, "marked.txt", "start\n").await;
        git(
            &worktree.path,
            &["update-index", "--assume-unchanged", "marked.txt"],
        );
        write(&worktree.path, "marked.txt", "changed\n");
        if edit {
            write(&worktree.path, "other.md", "edit\n");
        }

        assert_discarded(&fixture, &worktree, "work.txt", "start\n").await;
    }
}

#[tokio::test]
async fn an_added_empty_file_without_its_content_does_not_stop_a_discard() {
    let fixture = Fixture::new();
    let worktree = task_with_file(&fixture, "base.txt", "start\n").await;
    write(&worktree.path, "empty.txt", "");
    git(&worktree.path, &["add", "--intent-to-add", "empty.txt"]);

    assert_discarded(&fixture, &worktree, "empty.txt", "").await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_edit_made_during_a_discard_is_seen_next_to_a_file_that_does_not_follow_a_new_rule() {
    for (file, content) in [("late.txt", "late\n"), ("lines.txt", "late\n")] {
        let fixture = Fixture::new();
        let worktree = task_with_file(&fixture, "lines.txt", "one\r\ntwo\r\n").await;
        add_rule(&worktree, "*.txt text\n");
        write(&worktree.path, "other.md", "edit\n");
        let late = worktree.path.join(file);
        let edit = format!("echo late > '{}'", late.display());
        fixture.script(&fixture.repo, HOOK, "own hook", &edit);

        let stopped = discard(&fixture, &worktree).await;

        assert!(
            matches!(&stopped, Err(Error::WorktreeDirty { files, .. }) if files.iter().any(|dirty| dirty.path == file)),
            "{file}: {stopped:?}"
        );
        assert_eq!(read(&worktree.path, file), content);
        fs::remove_file(fixture.repo.join(HOOK)).unwrap();
        assert_discarded(&fixture, &worktree, file, content).await;
    }
}

#[tokio::test]
async fn a_discard_never_removes_edits_that_its_copy_does_not_have() {
    for file in ["note.md", "work.txt"] {
        let fixture = Fixture::new();
        for key in ["core.splitIndex", "index.skipHash"] {
            git(&fixture.repo, &["config", key, "true"]);
        }
        let worktree = fixture.task().await;
        write(&worktree.path, file, "edit\n");

        match discard(&fixture, &worktree).await {
            Ok(report) => assert_eq!(saved(&fixture, &report, file), b"edit\n"),
            Err(Error::WorktreeDirty { .. }) => {
                assert_eq!(read(&worktree.path, file), "edit\n");
            }
            Err(error) => panic!("{file}: {error}"),
        }
    }
}

use std::fs;

use crewdeck_git::{Error, SyncOutcome, TaskWorktree};

use crate::support::*;

const OWN_PROGRAM: &str = "ignored/program";

async fn task_with_program(fixture: &Fixture) -> TaskWorktree {
    write(&fixture.repo, ".gitattributes", "*.txt merge=own\n");
    commit(&fixture.repo, "rule");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, OWN_PROGRAM, "task", "");
    worktree
}

fn next_commit(fixture: &Fixture, worktree: &TaskWorktree) -> String {
    write(&worktree.path, "work.txt", "next\n");
    let next = commit(&worktree.path, "next");
    git(&worktree.path, &["reset", "-q", "--hard", "HEAD^"]);
    fixture.ran();
    next
}

#[tokio::test]
async fn work_that_comes_back_never_replaces_an_unsaved_edit() {
    for of_branch in [false, true] {
        let fixture = Fixture::new();
        let worktree = task_with_program(&fixture).await;
        let next = next_commit(&fixture, &worktree);
        let program = format!("sh {OWN_PROGRAM}");
        git(&fixture.repo, &["config", "merge.own.driver", &program]);
        if of_branch {
            let key = format!("branch.{}.mergeOptions", worktree.local_branch());
            git(&fixture.repo, &["config", &key, "--autostash"]);
        } else {
            git(&fixture.repo, &["config", "merge.autoStash", "true"]);
        }
        write(&worktree.path, "work.txt", "edit\n");
        let before = head(&worktree.path);

        let taken = fixture.git.apply_task_branch(&worktree, &next, &[]).await;

        fixture.assert_quiet("work that comes back");
        assert!(matches!(taken, Err(Error::Git { .. })), "{taken:?}");
        assert_eq!(read(&worktree.path, "work.txt"), "edit\n");
        assert_eq!(head(&worktree.path), before);
        assert_eq!(git(&fixture.repo, &["stash", "list"]), "");
    }
}

#[tokio::test]
async fn work_that_comes_back_is_taken_without_checking_signatures() {
    let fixture = Fixture::new();
    let worktree = task_with_program(&fixture).await;
    let next = next_commit(&fixture, &worktree);
    let text = git_output(&fixture.repo, &["cat-file", "commit", &next]).stdout;
    let text = String::from_utf8(text).unwrap();
    let signature =
        "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n x\n -----END PGP SIGNATURE-----\n\n";
    let signed = fixture.root().join("signed");
    fs::write(&signed, text.replacen("\n\n", signature, 1)).unwrap();
    let file = signed.to_string_lossy();
    let next = git(&fixture.repo, &["hash-object", "-w", "-t", "commit", &file]);
    let key = format!("branch.{}.mergeOptions", worktree.local_branch());
    git(&fixture.repo, &["config", &key, "--verify-signatures"]);
    git(&fixture.repo, &["config", "gpg.program", OWN_PROGRAM]);

    let taken = fixture.git.apply_task_branch(&worktree, &next, &[]).await;

    fixture.assert_quiet("signed work");
    assert_eq!(taken.unwrap(), SyncOutcome::Updated { head: next });
}

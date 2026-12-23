use std::path::PathBuf;

use crewdeck_git::{DiscardUncommitted, Error};

use crate::support::*;

#[tokio::test]
async fn git_records_that_a_task_can_write_start_no_program() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let worktree = fixture.task().await;
    let records = git(&worktree.path, &["rev-parse", "--absolute-git-dir"]);
    let records = PathBuf::from(records);
    for hook in [
        "post-checkout",
        "post-index-change",
        "reference-transaction",
    ] {
        fixture.script(&records, &format!("hooks/{hook}"), hook, "true");
    }
    fixture.script(&worktree.path, "ignored/own", "own", "cat");
    let own = worktree.path.join("ignored/own");
    let own = own.to_string_lossy().replace('\\', "/");
    let hooks = records.join("hooks").to_string_lossy().replace('\\', "/");
    let settings = format!(
        "[core]\n\thooksPath = \"{hooks}\"\n\tfsmonitor = \"{own}\"\n\tsshCommand = \"{own}\"\n[filter \"f\"]\n\tclean = \"{own}\"\n[credential]\n\thelper = \"{own}\"\n"
    );
    write(&records, "config", &settings);
    write(&records, "config.worktree", &settings);
    write(&records, "info/attributes", "*.txt filter=f\n");
    write(&records, "modules/nested/config", &settings);
    write(&worktree.path, "work.txt", "work\n");

    fixture.use_every_call(&worktree).await;
}

#[tokio::test]
async fn a_task_branch_that_stands_for_another_branch_never_changes_that_branch() {
    for uncommitted in [DiscardUncommitted::No, DiscardUncommitted::Yes] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let start = head(&fixture.repo);
        let branch = format!("refs/heads/{}", worktree.branch);
        git(&fixture.repo, &["symbolic-ref", &branch, "refs/heads/main"]);

        let discarded = fixture
            .git
            .discard_task(worktree.task_id, &start, uncommitted)
            .await;

        assert!(matches!(discarded, Err(Error::NotOwned { .. })));
        let main = git(&fixture.repo, &["rev-parse", "refs/heads/main"]);
        assert_eq!(main, start);
        assert!(worktree.path.is_dir());
    }
}

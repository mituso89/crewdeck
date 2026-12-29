#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crewdeck_git::Git;
use crewdeck_store::Store;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
async fn removing_a_project_removes_its_check_folder() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let project = crewdeck_core::ensure_project(&store, &repo).await.unwrap();
    let folder = Git::new(&repo, dir.path().join("worktrees"))
        .open_check_folder(project.id, &head)
        .await
        .unwrap();
    let path = folder.path().to_owned();
    std::fs::write(path.join("built"), "kept by the last check").unwrap();
    drop(folder);

    crewdeck_core::remove_project(&store, dir.path(), project.id)
        .await
        .unwrap();

    assert!(!path.exists());
    let left = git(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(left.matches("worktree ").count(), 1, "{left}");
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crewdeck_store::Store;
use crewdeck_types::{ProjectId, SecondTarget};

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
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
}

fn target(project_id: ProjectId, branch: &str) -> SecondTarget {
    SecondTarget {
        project_id,
        branch: branch.to_owned(),
        first_draft: true,
        first_label: None,
        first_assignee: None,
    }
}

#[tokio::test]
async fn a_second_target_must_be_on_origin_unless_origin_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(dir.path(), &["init", "-q", "--bare", "origin.git"]);
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
    git(&repo, &["remote", "add", "origin", "../origin.git"]);
    git(&repo, &["push", "-q", "origin", "main:test/integration"]);
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let project = crewdeck_core::ensure_project(&store, &repo).await.unwrap();
    let set = |branch: &str| {
        crewdeck_core::set_second_target(&store, dir.path(), target(project.id, branch))
    };

    let refused = set("test/integratoin").await.unwrap_err();
    assert!(
        refused
            .message
            .contains("`test/integratoin` is not a branch on origin"),
        "{}",
        refused.message
    );
    assert!(set(" ").await.is_err());
    let saved = set(" test/integration ").await.unwrap();
    assert_eq!(saved.branch, "test/integration");

    git(&repo, &["remote", "set-url", "origin", "../gone.git"]);
    assert_eq!(set("staging").await.unwrap().branch, "staging");

    crewdeck_core::remove_second_target(&store, project.id)
        .await
        .unwrap();
    let left = store.reader().unwrap().second_target(project.id).unwrap();
    assert_eq!(left, None);
}

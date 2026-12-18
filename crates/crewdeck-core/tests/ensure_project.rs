use std::process::Command;
use std::sync::Arc;

use crewdeck_store::Store;

#[tokio::test]
async fn registering_the_same_repository_twice_returns_the_same_project() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("nested")).unwrap();
    let init = Command::new("git")
        .current_dir(&repo)
        .args(["init", "-b", "main"])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());

    let first = crewdeck_core::ensure_project(&store, &repo).await.unwrap();
    let second = crewdeck_core::ensure_project(&store, &repo.join("nested"))
        .await
        .unwrap();

    let root = Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .unwrap();
    assert!(
        root.status.success(),
        "{}",
        String::from_utf8_lossy(&root.stderr)
    );
    let root = String::from_utf8_lossy(&root.stdout).trim().to_owned();
    assert_eq!(first.id, second.id);
    assert_eq!(first.repo_path, root);
    assert_eq!(first.name, "repo");
    store.close().await;
}

#[tokio::test]
async fn a_path_outside_a_repository_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());

    let error = crewdeck_core::ensure_project(&store, &outside)
        .await
        .unwrap_err();

    assert!(
        error.message.contains("not inside a git repository"),
        "{error:?}"
    );
    assert!(store.reader().unwrap().projects().unwrap().is_empty());
    store.close().await;
}

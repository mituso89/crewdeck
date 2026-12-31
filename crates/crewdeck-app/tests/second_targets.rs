use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_app::{AppState, remove_second_target, set_second_target, settings};
use crewdeck_core::MemorySecretStore;
use crewdeck_types::SecondTarget;

#[tokio::test]
async fn every_change_of_the_second_target_returns_the_new_settings() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let repo = dir.path().join("repo");
    let writer = state.store.writer();
    let project = writer
        .create_project("harbor", repo.to_str().unwrap())
        .await
        .unwrap();
    let wanted = SecondTarget {
        project_id: project.id,
        branch: "test/integration".to_owned(),
        first_draft: true,
        first_label: Some("bug".to_owned()),
        first_assignee: Some("@me".to_owned()),
    };

    let view = set_second_target(&state, wanted.clone()).await.unwrap();
    assert_eq!(view.second_targets, std::slice::from_ref(&wanted));
    assert_eq!(settings(&state).await.unwrap().second_targets, [wanted]);
    let view = remove_second_target(&state, project.id).await.unwrap();
    assert_eq!(view.second_targets, []);
}

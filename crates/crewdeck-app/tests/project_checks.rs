use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_app::{
    AppState, add_project_check, clean_check_folder, delete_project_check, set_check_minutes,
    settings,
};
use crewdeck_core::MemorySecretStore;
use crewdeck_types::{AddProjectCheck, SetCheckMinutes};

#[tokio::test]
async fn every_change_of_a_required_check_returns_the_new_settings() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let repo = dir.path().join("repo");
    let project = state
        .store
        .writer()
        .create_project("harbor", repo.to_str().unwrap())
        .await
        .unwrap();
    let add = |command: &str| AddProjectCheck {
        project_id: project.id,
        command: command.to_owned(),
        minutes: 30,
    };

    let view = add_project_check(&state, add("npm test")).await.unwrap();
    assert_eq!(view.project_checks.len(), 1);
    let check = view.project_checks[0].clone();
    assert_eq!((check.command.as_str(), check.minutes), ("npm test", 30));

    let refused = add_project_check(&state, add("npm test | tee log"))
        .await
        .unwrap_err();
    assert!(refused.message.contains('|'), "{}", refused.message);

    let view = set_check_minutes(
        &state,
        SetCheckMinutes {
            check_id: check.id,
            minutes: 45,
        },
    )
    .await
    .unwrap();
    assert_eq!(view.project_checks[0].minutes, 45);
    assert!(!clean_check_folder(&state, project.id).await.unwrap());

    let view = delete_project_check(&state, check.id).await.unwrap();
    assert!(view.project_checks.is_empty());
    assert!(settings(&state).await.unwrap().project_checks.is_empty());
}

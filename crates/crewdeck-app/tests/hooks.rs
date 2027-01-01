use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_app::AppState;
use crewdeck_core::MemorySecretStore;
use crewdeck_types::{
    AddHook, AddedHook, CoreCommand, Hook, HookId, RemoveProject, ServiceKey, SetHookEnabled,
    SettingsView,
};

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    add_hook(input: AddHook) -> AddedHook(AddedHook) = CoreCommand::AddHook(input);
    delete_hook(hook_id: HookId) -> Hooks(Vec<Hook>) = CoreCommand::DeleteHook { hook_id };
    hooks() -> Hooks(Vec<Hook>) = CoreCommand::Hooks;
    remove_project(input: RemoveProject) -> Settings(SettingsView) = CoreCommand::RemoveProject(input);
    service_keys() -> ServiceKeys(Vec<ServiceKey>) = CoreCommand::ServiceKeys;
    set_hook_enabled(input: SetHookEnabled) -> Hooks(Vec<Hook>) = CoreCommand::SetHookEnabled(input);
}

#[tokio::test]
async fn settings_commands_return_the_hooks_after_every_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    assert!(hooks(&state).await.unwrap().is_empty());
    let project = state
        .core
        .store
        .writer()
        .create_project("harbor", "/harbor")
        .await
        .unwrap();
    let input = |name: &str, project_id| {
        serde_json::from_value::<AddHook>(serde_json::json!({
            "name": name,
            "projectId": project_id,
            "kind": "webhook",
            "events": ["card.waiting"],
            "address": "https://hooks.example.test/top-secret",
        }))
        .unwrap()
    };
    let first = add_hook(&state, input("first", None)).await.unwrap();
    assert!(first.signing_key.is_some());
    let second = add_hook(&state, input("second", Some(project.id)));
    let list = second.await.unwrap().hooks;
    assert_eq!(list.len(), 2);
    assert!(!format!("{list:?}").contains("top-secret"));

    let off = SetHookEnabled {
        hook_id: first.hook_id,
        on: false,
    };
    assert!(!set_hook_enabled(&state, off).await.unwrap()[0].enabled);
    let project_id = project.id;
    remove_project(&state, RemoveProject { project_id })
        .await
        .unwrap();
    assert_eq!(hooks(&state).await.unwrap().len(), 1);
    assert!(delete_hook(&state, first.hook_id).await.unwrap().is_empty());
    assert!(service_keys(&state).await.unwrap().is_empty());
}

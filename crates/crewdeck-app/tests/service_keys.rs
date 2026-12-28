use std::collections::HashMap;
use std::sync::Arc;

use crewdeck_app::{
    AppState, add_service_key, delete_service_key, replace_service_key, service_keys,
};
use crewdeck_core::MemorySecretStore;
use crewdeck_types::{AddServiceKey, ReplaceServiceKey, SecretText};

#[tokio::test]
async fn settings_commands_return_the_keys_without_their_values_after_every_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    assert!(service_keys(&state).await.unwrap().is_empty());

    let input: AddServiceKey = serde_json::from_value(serde_json::json!({
        "service": "Azure DevOps",
        "name": "Outreach",
        "value": "first-secret",
    }))
    .unwrap();
    let list = add_service_key(&state, input.clone()).await.unwrap();
    let shown = serde_json::to_value(&list).unwrap();
    let mut fields: Vec<&str> = shown[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        [
            "createdAtMs",
            "id",
            "name",
            "onlyInMemory",
            "service",
            "updatedAtMs"
        ]
    );
    assert!(!shown.to_string().contains("first-secret"));
    let refused = add_service_key(&state, input).await.unwrap_err();
    assert_eq!(
        refused.message,
        "there is already a key named Outreach for Azure DevOps; choose another name, replace that one in Settings > Service keys, or delete it first with crewdeck-cli service-key delete"
    );

    let replaced = replace_service_key(
        &state,
        ReplaceServiceKey {
            service_key_id: list[0].id,
            value: SecretText::new("second-secret".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(replaced[0].id, list[0].id);
    assert_eq!(
        state.service_keys.value(list[0].id).await.unwrap().reveal(),
        "second-secret"
    );
    assert!(
        delete_service_key(&state, list[0].id)
            .await
            .unwrap()
            .is_empty()
    );
}

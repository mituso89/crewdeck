use std::sync::Arc;

use crewdeck_app::AppState;
use crewdeck_core::MemorySecretStore;
use crewdeck_types::{AddDirection, CoreCommand, Direction, DirectionId, UpdateDirection};

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    add_direction(input: AddDirection) -> Directions(Vec<Direction>) = CoreCommand::AddDirection(input);
    delete_direction(direction_id: DirectionId) -> Directions(Vec<Direction>) = CoreCommand::DeleteDirection { direction_id };
    directions() -> Directions(Vec<Direction>) = CoreCommand::Directions;
    update_direction(input: UpdateDirection) -> Directions(Vec<Direction>) = CoreCommand::UpdateDirection(input);
}

#[tokio::test]
async fn settings_commands_return_the_list_after_every_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        std::collections::HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    assert!(directions(&state).await.unwrap().is_empty());

    let input = AddDirection {
        project_id: None,
        text: "write the tests first".to_owned(),
    };
    let list = add_direction(&state, input.clone()).await.unwrap();
    assert_eq!(list.len(), 1);
    let refused = add_direction(&state, input).await.unwrap_err();
    assert_eq!(
        refused.message,
        "this direction is already kept for all projects"
    );

    let update = |direction_id| UpdateDirection {
        direction_id,
        project_id: None,
        text: "use spaces".to_owned(),
    };
    let changed = update_direction(&state, update(list[0].id)).await.unwrap();
    assert_eq!(changed[0].id, list[0].id);
    assert_eq!(changed[0].text, "use spaces");
    assert!(
        update_direction(&state, update(DirectionId::new()))
            .await
            .is_err()
    );
    assert!(
        delete_direction(&state, list[0].id)
            .await
            .unwrap()
            .is_empty()
    );
}

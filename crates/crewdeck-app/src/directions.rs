use crewdeck_core::{command_error, read};
use crewdeck_store::Reader;
use crewdeck_types::{AddDirection, CommandError, Direction, DirectionId, UpdateDirection};

use crate::AppState;

pub async fn directions(state: &AppState) -> Result<Vec<Direction>, CommandError> {
    read(&state.store, Reader::directions).await
}

pub async fn add_direction(
    state: &AppState,
    input: AddDirection,
) -> Result<Vec<Direction>, CommandError> {
    state
        .store
        .writer()
        .add_direction(input.project_id, &input.text)
        .await
        .map_err(|error| command_error(&error))?;
    directions(state).await
}

pub async fn update_direction(
    state: &AppState,
    input: UpdateDirection,
) -> Result<Vec<Direction>, CommandError> {
    state
        .store
        .writer()
        .update_direction(input.direction_id, input.project_id, &input.text)
        .await
        .map_err(|error| command_error(&error))?;
    directions(state).await
}

pub async fn delete_direction(
    state: &AppState,
    direction_id: DirectionId,
) -> Result<Vec<Direction>, CommandError> {
    state
        .store
        .writer()
        .delete_direction(direction_id)
        .await
        .map_err(|error| command_error(&error))?;
    directions(state).await
}

#[tauri::command(rename = "directions")]
pub(crate) async fn directions_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<Direction>, CommandError> {
    directions(&state).await
}

#[tauri::command(rename = "add_direction")]
pub(crate) async fn add_direction_command(
    state: tauri::State<'_, AppState>,
    input: AddDirection,
) -> Result<Vec<Direction>, CommandError> {
    add_direction(&state, input).await
}

#[tauri::command(rename = "update_direction")]
pub(crate) async fn update_direction_command(
    state: tauri::State<'_, AppState>,
    input: UpdateDirection,
) -> Result<Vec<Direction>, CommandError> {
    update_direction(&state, input).await
}

#[tauri::command(rename = "delete_direction")]
pub(crate) async fn delete_direction_command(
    state: tauri::State<'_, AppState>,
    direction_id: DirectionId,
) -> Result<Vec<Direction>, CommandError> {
    delete_direction(&state, direction_id).await
}

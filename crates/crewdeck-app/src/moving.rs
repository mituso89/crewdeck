use crewdeck_types::{
    CommandError, ComputerMoveResult, ComputerMoveView, MoveRoute, MoveToComputer,
};

use crate::AppState;

pub async fn look_at_move(
    state: &AppState,
    route: MoveRoute,
) -> Result<ComputerMoveView, CommandError> {
    state.computers.look_at_move(&state.core, route).await
}

pub async fn move_to_computer(
    state: &AppState,
    input: MoveToComputer,
) -> Result<ComputerMoveResult, CommandError> {
    state.computers.move_to_computer(&state.core, input).await
}

pub async fn keep_moving_task(state: &AppState, route: MoveRoute) -> Result<(), CommandError> {
    state.computers.keep_moving_task(&state.core, route).await
}

#[tauri::command(rename = "look_at_move")]
pub(crate) async fn look_at_move_command(
    state: tauri::State<'_, AppState>,
    route: MoveRoute,
) -> Result<ComputerMoveView, CommandError> {
    look_at_move(&state, route).await
}

#[tauri::command(rename = "move_to_computer")]
pub(crate) async fn move_to_computer_command(
    state: tauri::State<'_, AppState>,
    input: MoveToComputer,
) -> Result<ComputerMoveResult, CommandError> {
    move_to_computer(&state, input).await
}

#[tauri::command(rename = "keep_moving_task")]
pub(crate) async fn keep_moving_task_command(
    state: tauri::State<'_, AppState>,
    route: MoveRoute,
) -> Result<(), CommandError> {
    keep_moving_task(&state, route).await
}

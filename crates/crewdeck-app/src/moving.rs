use crewdeck_types::{
    CommandError, MoveResult, MoveTask, MoveView, MovedTasks, OpenMovedTask, TaskId,
    TaskStartedAgain,
};
use tauri::AppHandle;

use crate::{AppState, SeatSlot, emit_changed};

#[tauri::command(rename = "move_preview")]
pub(crate) async fn move_preview_command(
    state: tauri::State<'_, AppState>,
    task_id: TaskId,
) -> Result<MoveView, CommandError> {
    state.mover.preview(task_id).await
}

#[tauri::command(rename = "move_task")]
pub(crate) async fn move_task_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    seats: tauri::State<'_, SeatSlot>,
    input: MoveTask,
) -> Result<MoveResult, CommandError> {
    let crew = seats
        .0
        .lock()
        .await
        .as_ref()
        .and_then(crewdeck_core::AssistantSeat::crew);
    let (result, last_seq) = state.mover.move_task(crew, &input).await?;
    emit_changed(&app, last_seq);
    Ok(result)
}

#[tauri::command(rename = "moved_tasks")]
pub(crate) async fn moved_tasks_command(
    state: tauri::State<'_, AppState>,
) -> Result<MovedTasks, CommandError> {
    state.mover.moved_tasks().await
}

#[tauri::command(rename = "open_moved_task")]
pub(crate) async fn open_moved_task_command(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: OpenMovedTask,
) -> Result<TaskStartedAgain, CommandError> {
    let (opened, last_seq) = state.mover.open(input).await?;
    emit_changed(&app, last_seq);
    Ok(opened)
}

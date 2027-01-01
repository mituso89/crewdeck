use std::sync::Arc;

use crewdeck_core::AllComputers;
use crewdeck_types::{
    AddProjectOn, ChangeComputer, ChangedComputer, CommandError, ComputerId, ComputerSignIns,
    MessageSent, MessageTo, Project, RequestId, WaitingMessage,
};

use crate::AppState;

fn all_computers(state: &AppState) -> AllComputers {
    AllComputers {
        core: Arc::clone(&state.core),
        computers: Arc::clone(&state.computers),
    }
}

#[tauri::command(rename = "send_to_computer")]
pub(crate) async fn send_to_computer_command(
    state: tauri::State<'_, AppState>,
    input: MessageTo,
) -> Result<MessageSent, CommandError> {
    state.computers.send_message(input).await
}

#[tauri::command(rename = "waiting_messages")]
pub(crate) async fn waiting_messages_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<WaitingMessage>, CommandError> {
    state.computers.waiting_messages().await
}

#[tauri::command(rename = "cancel_message")]
pub(crate) async fn cancel_message_command(
    state: tauri::State<'_, AppState>,
    computer_id: ComputerId,
    message_id: RequestId,
) -> Result<Vec<WaitingMessage>, CommandError> {
    state
        .computers
        .cancel_message(computer_id, message_id)
        .await
}

#[tauri::command(rename = "add_project_on")]
pub(crate) async fn add_project_on_command(
    state: tauri::State<'_, AppState>,
    input: AddProjectOn,
) -> Result<Project, CommandError> {
    all_computers(&state).add_project(input).await
}

#[tauri::command(rename = "change_computer")]
pub(crate) async fn change_computer_command(
    state: tauri::State<'_, AppState>,
    input: ChangeComputer,
) -> Result<ChangedComputer, CommandError> {
    all_computers(&state).change_computer(input).await
}

#[tauri::command(rename = "computer_sign_ins")]
pub(crate) async fn computer_sign_ins_command(
    state: tauri::State<'_, AppState>,
    computer_id: ComputerId,
) -> Result<ComputerSignIns, CommandError> {
    all_computers(&state).sign_ins(computer_id).await
}

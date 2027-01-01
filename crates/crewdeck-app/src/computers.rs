use std::sync::Arc;

use crewdeck_types::{
    AddComputer, AddedComputer, CommandError, ComputerId, ComputerView, CoreAnswer, CoreCommand,
    OtherComputer, OtherConversation, UpdateComputer, UpdatedComputer,
};
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

use crate::AppState;

pub fn computers(state: &AppState) -> Vec<ComputerView> {
    state.computers.list()
}

pub async fn computer_suggestions(state: &AppState) -> Result<Vec<String>, CommandError> {
    state.computers.suggestions().await
}

pub async fn add_computer(
    state: &AppState,
    input: AddComputer,
) -> Result<AddedComputer, CommandError> {
    let computers = Arc::clone(&state.computers);
    state
        .core
        .checks
        .unless_quit(async move { computers.add(&input).await })
        .await?
}

pub async fn update_computer(
    state: &AppState,
    input: UpdateComputer,
) -> Result<UpdatedComputer, CommandError> {
    let computers = Arc::clone(&state.computers);
    state
        .core
        .checks
        .unless_quit(async move { computers.update_there(&input).await })
        .await?
}

pub fn check_computer(
    state: &AppState,
    computer_id: ComputerId,
) -> Result<Vec<ComputerView>, CommandError> {
    state.computers.check_again(computer_id)
}

pub async fn remove_computer(
    state: &AppState,
    computer_id: ComputerId,
) -> Result<Vec<ComputerView>, CommandError> {
    state.computers.remove(computer_id).await
}

pub async fn request_on_computer(
    state: &AppState,
    computer_id: ComputerId,
    command: CoreCommand,
) -> Result<CoreAnswer, CommandError> {
    state.computers.request(computer_id, command).await
}

pub(crate) async fn forward_changes(
    app: AppHandle,
    event: &'static str,
    mut changes: watch::Receiver<u64>,
) {
    while changes.changed().await.is_ok() {
        if let Err(error) = app.emit(event, ()) {
            eprintln!("failed to emit {event}: {error}");
        }
    }
}

#[tauri::command(rename = "computers")]
pub(crate) async fn computers_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ComputerView>, CommandError> {
    Ok(computers(&state))
}

#[tauri::command(rename = "computer_suggestions")]
pub(crate) async fn computer_suggestions_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, CommandError> {
    computer_suggestions(&state).await
}

#[tauri::command(rename = "add_computer")]
pub(crate) async fn add_computer_command(
    state: tauri::State<'_, AppState>,
    input: AddComputer,
) -> Result<AddedComputer, CommandError> {
    add_computer(&state, input).await
}

#[tauri::command(rename = "update_computer")]
pub(crate) async fn update_computer_command(
    state: tauri::State<'_, AppState>,
    input: UpdateComputer,
) -> Result<UpdatedComputer, CommandError> {
    update_computer(&state, input).await
}

#[tauri::command(rename = "check_computer")]
pub(crate) async fn check_computer_command(
    state: tauri::State<'_, AppState>,
    computer_id: ComputerId,
) -> Result<Vec<ComputerView>, CommandError> {
    check_computer(&state, computer_id)
}

#[tauri::command(rename = "remove_computer")]
pub(crate) async fn remove_computer_command(
    state: tauri::State<'_, AppState>,
    computer_id: ComputerId,
) -> Result<Vec<ComputerView>, CommandError> {
    remove_computer(&state, computer_id).await
}

#[tauri::command(rename = "other_computers")]
pub(crate) async fn other_computers_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OtherComputer>, CommandError> {
    Ok(state.computers.others())
}

#[tauri::command(rename = "other_conversations")]
pub(crate) async fn other_conversations_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OtherConversation>, CommandError> {
    Ok(state.computers.conversations())
}

#[tauri::command(rename = "request_on_computer")]
pub(crate) async fn request_on_computer_command(
    state: tauri::State<'_, AppState>,
    computer_id: ComputerId,
    command: CoreCommand,
) -> Result<CoreAnswer, CommandError> {
    request_on_computer(&state, computer_id, command).await
}

#[tauri::command(rename = "remote_access_problem")]
pub(crate) async fn remote_access_problem_command(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, CommandError> {
    let allowed = state.core.remote_access.require().await;
    Ok(allowed.err().map(|error| error.message))
}

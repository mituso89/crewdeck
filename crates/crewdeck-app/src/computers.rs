use std::sync::Arc;

use crewdeck_types::{AddComputer, AddedComputer, CommandError, ComputerId, ComputerView};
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

pub(crate) async fn forward_changes(app: AppHandle, mut changes: watch::Receiver<u64>) {
    while changes.changed().await.is_ok() {
        if let Err(error) = app.emit("computers-changed", ()) {
            eprintln!("failed to emit computers-changed: {error}");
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

use crewdeck_types::{CodeHostId, CodeHostView, CommandError, SaveCodeHost};

use crate::AppState;

pub async fn code_hosts(state: &AppState) -> Result<Vec<CodeHostView>, CommandError> {
    state.code_hosts.list().await
}

pub async fn save_code_host(
    state: &AppState,
    input: SaveCodeHost,
) -> Result<Vec<CodeHostView>, CommandError> {
    state.code_hosts.save(input).await?;
    code_hosts(state).await
}

pub async fn remove_code_host(
    state: &AppState,
    code_host_id: CodeHostId,
) -> Result<Vec<CodeHostView>, CommandError> {
    state.code_hosts.remove(code_host_id).await?;
    code_hosts(state).await
}

#[tauri::command(rename = "code_hosts")]
pub(crate) async fn code_hosts_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<CodeHostView>, CommandError> {
    code_hosts(&state).await
}

#[tauri::command(rename = "save_code_host")]
pub(crate) async fn save_code_host_command(
    state: tauri::State<'_, AppState>,
    input: SaveCodeHost,
) -> Result<Vec<CodeHostView>, CommandError> {
    save_code_host(&state, input).await
}

#[tauri::command(rename = "remove_code_host")]
pub(crate) async fn remove_code_host_command(
    state: tauri::State<'_, AppState>,
    code_host_id: CodeHostId,
) -> Result<Vec<CodeHostView>, CommandError> {
    remove_code_host(&state, code_host_id).await
}

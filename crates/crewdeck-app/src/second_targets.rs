use crewdeck_types::{CommandError, ProjectId, SecondTarget, SettingsView};

use crate::{AppState, settings};

pub async fn set_second_target(
    state: &AppState,
    input: SecondTarget,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_second_target(&state.store, &state.data_dir, input).await?;
    settings(state).await
}

pub async fn remove_second_target(
    state: &AppState,
    project_id: ProjectId,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::remove_second_target(&state.store, project_id).await?;
    settings(state).await
}

#[tauri::command(rename = "set_second_target")]
pub(crate) async fn set_second_target_command(
    state: tauri::State<'_, AppState>,
    input: SecondTarget,
) -> Result<SettingsView, CommandError> {
    set_second_target(&state, input).await
}

#[tauri::command(rename = "remove_second_target")]
pub(crate) async fn remove_second_target_command(
    state: tauri::State<'_, AppState>,
    project_id: ProjectId,
) -> Result<SettingsView, CommandError> {
    remove_second_target(&state, project_id).await
}

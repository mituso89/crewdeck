use crewdeck_types::{
    AddProjectCheck, CheckId, CommandError, ProjectId, SetCheckMinutes, SettingsView,
};

use crate::{AppState, settings};

pub async fn add_project_check(
    state: &AppState,
    input: AddProjectCheck,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::add_project_check(&state.store, input).await?;
    settings(state).await
}

pub async fn set_check_minutes(
    state: &AppState,
    input: SetCheckMinutes,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::set_check_minutes(&state.store, input).await?;
    settings(state).await
}

pub async fn delete_project_check(
    state: &AppState,
    check_id: CheckId,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::delete_project_check(&state.store, check_id).await?;
    settings(state).await
}

pub async fn clean_check_folder(
    state: &AppState,
    project_id: ProjectId,
) -> Result<bool, CommandError> {
    crewdeck_core::clean_check_folder(&state.store, &state.check_root, project_id).await
}

#[tauri::command(rename = "add_project_check")]
pub(crate) async fn add_project_check_command(
    state: tauri::State<'_, AppState>,
    input: AddProjectCheck,
) -> Result<SettingsView, CommandError> {
    add_project_check(&state, input).await
}

#[tauri::command(rename = "set_check_minutes")]
pub(crate) async fn set_check_minutes_command(
    state: tauri::State<'_, AppState>,
    input: SetCheckMinutes,
) -> Result<SettingsView, CommandError> {
    set_check_minutes(&state, input).await
}

#[tauri::command(rename = "delete_project_check")]
pub(crate) async fn delete_project_check_command(
    state: tauri::State<'_, AppState>,
    check_id: CheckId,
) -> Result<SettingsView, CommandError> {
    delete_project_check(&state, check_id).await
}

#[tauri::command(rename = "clean_check_folder")]
pub(crate) async fn clean_check_folder_command(
    state: tauri::State<'_, AppState>,
    project_id: ProjectId,
) -> Result<bool, CommandError> {
    clean_check_folder(&state, project_id).await
}

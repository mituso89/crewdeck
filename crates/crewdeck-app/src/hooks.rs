use crewdeck_types::{AddHook, AddedHook, CommandError, Hook, HookId, SetHookEnabled};

use crate::AppState;

pub async fn hooks(state: &AppState) -> Result<Vec<Hook>, CommandError> {
    Ok(state.hooks.list().await?)
}

pub async fn add_hook(state: &AppState, input: AddHook) -> Result<AddedHook, CommandError> {
    Ok(state.hooks.add(input).await?)
}

pub async fn set_hook_enabled(
    state: &AppState,
    input: SetHookEnabled,
) -> Result<Vec<Hook>, CommandError> {
    Ok(state.hooks.set_enabled(input).await?)
}

pub async fn delete_hook(state: &AppState, hook_id: HookId) -> Result<Vec<Hook>, CommandError> {
    Ok(state.hooks.delete(hook_id).await?)
}

#[tauri::command(rename = "hooks")]
pub(crate) async fn hooks_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<Hook>, CommandError> {
    hooks(&state).await
}

#[tauri::command(rename = "add_hook")]
pub(crate) async fn add_hook_command(
    state: tauri::State<'_, AppState>,
    input: AddHook,
) -> Result<AddedHook, CommandError> {
    add_hook(&state, input).await
}

#[tauri::command(rename = "set_hook_enabled")]
pub(crate) async fn set_hook_enabled_command(
    state: tauri::State<'_, AppState>,
    input: SetHookEnabled,
) -> Result<Vec<Hook>, CommandError> {
    set_hook_enabled(&state, input).await
}

#[tauri::command(rename = "delete_hook")]
pub(crate) async fn delete_hook_command(
    state: tauri::State<'_, AppState>,
    hook_id: HookId,
) -> Result<Vec<Hook>, CommandError> {
    delete_hook(&state, hook_id).await
}

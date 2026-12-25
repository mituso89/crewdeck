use crewdeck_types::{AddServiceKey, CommandError, ReplaceServiceKey, ServiceKey, ServiceKeyId};

use crate::AppState;

pub async fn service_keys(state: &AppState) -> Result<Vec<ServiceKey>, CommandError> {
    Ok(state.service_keys.list().await?)
}

pub async fn add_service_key(
    state: &AppState,
    input: AddServiceKey,
) -> Result<Vec<ServiceKey>, CommandError> {
    state.service_keys.add(input).await?;
    service_keys(state).await
}

pub async fn replace_service_key(
    state: &AppState,
    input: ReplaceServiceKey,
) -> Result<Vec<ServiceKey>, CommandError> {
    state.service_keys.replace(input).await?;
    service_keys(state).await
}

pub async fn delete_service_key(
    state: &AppState,
    service_key_id: ServiceKeyId,
) -> Result<Vec<ServiceKey>, CommandError> {
    state.service_keys.delete(service_key_id).await?;
    service_keys(state).await
}

#[tauri::command(rename = "service_keys")]
pub(crate) async fn service_keys_command(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<ServiceKey>, CommandError> {
    service_keys(&state).await
}

#[tauri::command(rename = "add_service_key")]
pub(crate) async fn add_service_key_command(
    state: tauri::State<'_, AppState>,
    input: AddServiceKey,
) -> Result<Vec<ServiceKey>, CommandError> {
    add_service_key(&state, input).await
}

#[tauri::command(rename = "replace_service_key")]
pub(crate) async fn replace_service_key_command(
    state: tauri::State<'_, AppState>,
    input: ReplaceServiceKey,
) -> Result<Vec<ServiceKey>, CommandError> {
    replace_service_key(&state, input).await
}

#[tauri::command(rename = "delete_service_key")]
pub(crate) async fn delete_service_key_command(
    state: tauri::State<'_, AppState>,
    service_key_id: ServiceKeyId,
) -> Result<Vec<ServiceKey>, CommandError> {
    delete_service_key(&state, service_key_id).await
}

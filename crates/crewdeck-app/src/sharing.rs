use crewdeck_core::command_error;
use crewdeck_types::{
    CardId, CardSharing, CommandError, SetShareCards, SettingsView, ShareCard, SharedCard,
};

use crate::{AppState, settings};

pub async fn set_share_cards(
    state: &AppState,
    input: SetShareCards,
) -> Result<SettingsView, CommandError> {
    state
        .store
        .writer()
        .set_project_share_cards(input.project_id, input.on)
        .await
        .map_err(|error| command_error(&error))?;
    settings(state).await
}

#[tauri::command(rename = "set_share_cards")]
pub(crate) async fn set_share_cards_command(
    state: tauri::State<'_, AppState>,
    input: SetShareCards,
) -> Result<SettingsView, CommandError> {
    set_share_cards(&state, input).await
}

pub async fn card_sharing(state: &AppState, card_id: CardId) -> Result<CardSharing, CommandError> {
    crewdeck_core::card_sharing(&state.forge, card_id).await
}

#[tauri::command(rename = "card_sharing")]
pub(crate) async fn card_sharing_command(
    state: tauri::State<'_, AppState>,
    card_id: CardId,
) -> Result<CardSharing, CommandError> {
    card_sharing(&state, card_id).await
}

#[tauri::command(rename = "creating_link")]
pub(crate) async fn creating_link_command(
    state: tauri::State<'_, AppState>,
) -> Result<Option<CardId>, CommandError> {
    Ok(state.forge.creating_link())
}

pub async fn share_card(state: &AppState, input: ShareCard) -> Result<SharedCard, CommandError> {
    crewdeck_core::share_card(&state.forge, input).await
}

#[tauri::command(rename = "share_card")]
pub(crate) async fn share_card_command(
    state: tauri::State<'_, AppState>,
    input: ShareCard,
) -> Result<SharedCard, CommandError> {
    share_card(&state, input).await
}

pub async fn remove_card_link(
    state: &AppState,
    card_id: CardId,
) -> Result<SettingsView, CommandError> {
    crewdeck_core::remove_card_link(&state.forge, card_id).await?;
    settings(state).await
}

#[tauri::command(rename = "remove_card_link")]
pub(crate) async fn remove_card_link_command(
    state: tauri::State<'_, AppState>,
    card_id: CardId,
) -> Result<SettingsView, CommandError> {
    remove_card_link(&state, card_id).await
}

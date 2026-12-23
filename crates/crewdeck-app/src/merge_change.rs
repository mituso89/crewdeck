use crewdeck_types::{CardId, CommandError, MergeFiles, MergeReview};

use crate::AppState;

pub async fn merge_review(
    state: &AppState,
    card_id: CardId,
) -> Result<Option<MergeReview>, CommandError> {
    crewdeck_core::merge_review(&state.store, card_id).await
}

#[tauri::command(rename = "merge_review")]
pub(crate) async fn merge_review_command(
    state: tauri::State<'_, AppState>,
    card_id: CardId,
) -> Result<Option<MergeReview>, CommandError> {
    merge_review(&state, card_id).await
}

pub async fn merge_files(
    state: &AppState,
    card_id: CardId,
) -> Result<Option<MergeFiles>, CommandError> {
    crewdeck_core::merge_files(&state.store, card_id).await
}

#[tauri::command(rename = "merge_files")]
pub(crate) async fn merge_files_command(
    state: tauri::State<'_, AppState>,
    card_id: CardId,
) -> Result<Option<MergeFiles>, CommandError> {
    merge_files(&state, card_id).await
}

use crewdeck_types::{CardId, CommandError, MergeReview};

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

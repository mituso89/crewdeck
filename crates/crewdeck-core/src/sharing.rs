use std::path::Path;
use std::sync::Arc;

use crewdeck_acp::command_search_path;
use crewdeck_forge::Forge;
use crewdeck_store::Store;
use crewdeck_types::{CardId, CardSharing, CommandError, ShareCard, SharedCard};

use crate::worktrees_dir;

#[must_use]
pub fn open_forge(store: Arc<Store>, dir: &Path) -> Forge {
    Forge::new(store, worktrees_dir(dir))
}

pub async fn card_sharing(forge: &Forge, card_id: CardId) -> Result<CardSharing, CommandError> {
    with_found_gh(forge)
        .await
        .card_sharing(card_id)
        .await
        .map_err(|error| forge_error(&error))
}

pub async fn share_card(forge: &Forge, input: ShareCard) -> Result<SharedCard, CommandError> {
    with_found_gh(forge)
        .await
        .share_card(input.card_id, &input.preview)
        .await
        .map_err(|error| forge_error(&error))
}

pub async fn remove_card_link(forge: &Forge, card_id: CardId) -> Result<(), CommandError> {
    with_found_gh(forge)
        .await
        .remove_card_link(card_id)
        .await
        .map_err(|error| forge_error(&error))
}

async fn with_found_gh(forge: &Forge) -> Forge {
    forge.clone().with_found_gh(command_search_path("gh")).await
}

fn forge_error(error: &crewdeck_forge::Error) -> CommandError {
    CommandError {
        message: error.to_string(),
    }
}

use crewdeck_types::{CardId, CardSharing, SharePreview, SharedCard};

use crate::gh::Gist;
use crate::markdown::card_markdown;
use crate::text::home_folders;
use crate::{Error, Forge, Result};

const FILE_NAME: &str = "card.md";

impl Forge {
    pub async fn card_sharing(&self, card_id: CardId) -> Result<CardSharing> {
        let share = self
            .read_store(move |reader| reader.card_share(card_id))
            .await?;
        if let Some(share) = share {
            return Ok(CardSharing::Shared {
                shared: share.shared,
            });
        }
        let preview = self.share_preview(card_id).await?;
        Ok(CardSharing::Preview { preview })
    }

    pub async fn share_card(&self, card_id: CardId, shown: &SharePreview) -> Result<SharedCard> {
        let preview = self.share_preview(card_id).await?;
        if preview != *shown {
            return Err(Error::SharePreviewChanged);
        }
        let writer = self.store.writer();
        writer.begin_card_share(card_id, preview.account).await?;
        let created = self
            .gh
            .create_gist(&preview.description, &preview.file_name, &preview.text)
            .await;
        let gist = match created {
            Ok(gist) => gist,
            Err(error) if error.proves_nothing_was_shared() => {
                writer.forget_card_share(card_id).await?;
                return Err(error);
            }
            Err(error) => self.gist_after_lost_answer(card_id, error).await?,
        };
        Ok(writer
            .finish_card_share(card_id, gist.id, gist.html_url)
            .await?)
    }

    pub async fn remove_card_link(&self, card_id: CardId) -> Result<()> {
        let share = self
            .read_store(move |reader| reader.card_share(card_id))
            .await?
            .ok_or_else(|| crewdeck_store::Error::NotFound {
                kind: "shared card",
                id: card_id.to_string(),
            })?;
        let owner = share.shared.account;
        let current = self.gh.account().await?;
        if current != owner {
            return Err(Error::ShareOwnedByAnother { owner, current });
        }
        let id = match share.remote_id {
            Some(id) => Some(id),
            None => self
                .gh
                .find_gist(&description(card_id))
                .await?
                .map(|gist| gist.id),
        };
        if let Some(id) = id {
            self.gh.delete_gist(&id).await?;
        }
        Ok(self.store.writer().forget_card_share(card_id).await?)
    }

    async fn share_preview(&self, card_id: CardId) -> Result<SharePreview> {
        let text = self
            .read_store(move |reader| {
                reader.check_shareable(card_id)?;
                let card =
                    reader
                        .card(card_id)?
                        .ok_or_else(|| crewdeck_store::Error::NotFound {
                            kind: "card",
                            id: card_id.to_string(),
                        })?;
                Ok(card_markdown(&card, &home_folders()))
            })
            .await?;
        Ok(SharePreview {
            account: self.gh.account().await?,
            file_name: FILE_NAME.to_owned(),
            description: description(card_id),
            text,
        })
    }

    async fn gist_after_lost_answer(&self, card_id: CardId, error: Error) -> Result<Gist> {
        match self.gh.find_gist(&description(card_id)).await {
            Ok(Some(gist)) => Ok(gist),
            Ok(None) | Err(_) => Err(Error::ShareUnclear {
                source: Box::new(error),
            }),
        }
    }
}

fn description(card_id: CardId) -> String {
    format!("Card shared from crewdeck ({card_id})")
}

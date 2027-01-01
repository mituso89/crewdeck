use std::sync::Arc;

use crewdeck_core::{Computers, NewCards, read};
use crewdeck_store::{Reader, Store};
use crewdeck_types::CommandError;
use tokio::sync::watch;

use super::{Notice, Notices, is_in_front, notice};

const NAMED_CARDS: usize = 3;

pub struct OtherCardWatch {
    changes: watch::Receiver<u64>,
    computers: Arc<Computers>,
    store: Arc<Store>,
    notices: Arc<Notices>,
}

impl OtherCardWatch {
    #[must_use]
    pub fn new(computers: Arc<Computers>, store: Arc<Store>, notices: Arc<Notices>) -> Self {
        Self {
            changes: computers.subscribe_views(),
            computers,
            store,
            notices,
        }
    }

    pub async fn run<F>(mut self, in_front: F)
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let in_front = Arc::new(in_front);
        while self.changes.changed().await.is_ok() && !self.store.is_closed() {
            if let Err(error) = self.notify_new_cards(&in_front).await {
                eprintln!(
                    "crewdeck: new cards of other computers could not be checked for a notification: {}",
                    error.message
                );
            }
        }
    }

    async fn notify_new_cards<F>(&self, in_front: &Arc<F>) -> Result<(), CommandError>
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let found = self.computers.take_new_cards().await;
        if found.is_empty()
            || !read(&self.store, Reader::settings).await?.notify_cards
            || is_in_front(in_front).await?
        {
            return Ok(());
        }
        for notice in found.iter().flat_map(notices_of) {
            self.notices.show(notice).await;
        }
        Ok(())
    }
}

fn notices_of(new: &NewCards) -> Vec<Notice> {
    if new.cards.len() > NAMED_CARDS {
        return vec![Notice {
            title: format!("{} new cards on {}", new.cards.len(), new.computer),
            body: "Decisions needed".to_owned(),
        }];
    }
    new.cards
        .iter()
        .map(|card| notice(card, Some(&new.computer)))
        .collect()
}

#[cfg(test)]
mod tests {
    use crewdeck_store::WaitingCard;
    use crewdeck_types::CardPurpose;

    use super::*;

    fn new_cards(count: usize) -> NewCards {
        NewCards {
            computer: "mac-mini".to_owned(),
            cards: (1..=count)
                .map(|number| WaitingCard {
                    purpose: CardPurpose::Decision,
                    task_key: "HA-3".to_owned(),
                    title: format!("Question {number}"),
                })
                .collect(),
        }
    }

    #[test]
    fn up_to_three_new_cards_are_named_with_their_computer() {
        let notices = notices_of(&new_cards(3));
        assert_eq!(notices.len(), 3);
        assert_eq!(
            notices[0],
            Notice {
                title: "HA-3 on mac-mini: Question 1".to_owned(),
                body: "Decision needed".to_owned(),
            }
        );
    }

    #[test]
    fn many_new_cards_make_one_notice() {
        let notices = notices_of(&new_cards(4));
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "4 new cards on mac-mini");
    }
}

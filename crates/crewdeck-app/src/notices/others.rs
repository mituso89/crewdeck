use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crewdeck_core::{Computers, read};
use crewdeck_store::{Reader, Store, WaitingCard};
use crewdeck_types::{CardId, CardShape, CommandError, ComputerId, OtherComputer, Snapshot};
use tokio::sync::watch;

use super::{Notice, Notices, is_in_front, notice};

const NAMED_CARDS: usize = 3;

type KnownCards = HashMap<ComputerId, HashSet<CardId>>;

pub struct OtherCardWatch {
    changes: watch::Receiver<u64>,
    computers: Arc<Computers>,
    store: Arc<Store>,
    notices: Arc<Notices>,
    known: KnownCards,
}

impl OtherCardWatch {
    #[must_use]
    pub fn new(computers: Arc<Computers>, store: Arc<Store>, notices: Arc<Notices>) -> Self {
        Self {
            changes: computers.subscribe_views(),
            computers,
            store,
            notices,
            known: KnownCards::new(),
        }
    }

    pub async fn start(mut self) -> Self {
        match read(&self.store, Reader::last_views).await {
            Ok(views) => {
                self.known = views
                    .into_iter()
                    .map(|(id, view, _)| (id, questions(&view.snapshot)))
                    .collect();
            }
            Err(error) => eprintln!(
                "crewdeck: what the other computers last showed could not be read: {}",
                error.message
            ),
        }
        self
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

    async fn notify_new_cards<F>(&mut self, in_front: &Arc<F>) -> Result<(), CommandError>
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        let found = new_notices(&mut self.known, &self.computers.others());
        if found.is_empty()
            || !read(&self.store, Reader::settings).await?.notify_cards
            || is_in_front(in_front).await?
        {
            return Ok(());
        }
        for notice in found {
            self.notices.show(notice).await;
        }
        Ok(())
    }
}

fn questions(snapshot: &Snapshot) -> HashSet<CardId> {
    snapshot
        .open_cards
        .iter()
        .filter(|card| matches!(card.shape, CardShape::Decision { .. }))
        .map(|card| card.id)
        .collect()
}

fn new_notices(known: &mut KnownCards, computers: &[OtherComputer]) -> Vec<Notice> {
    known.retain(|id, _| computers.iter().any(|computer| computer.id == *id));
    computers
        .iter()
        .flat_map(|computer| {
            let now = questions(&computer.snapshot);
            match known.insert(computer.id, now.clone()) {
                Some(before) => notices_of(computer, &now.difference(&before).copied().collect()),
                None => Vec::new(),
            }
        })
        .collect()
}

fn notices_of(computer: &OtherComputer, new: &HashSet<CardId>) -> Vec<Notice> {
    if new.len() > NAMED_CARDS {
        return vec![Notice {
            title: format!("{} new cards on {}", new.len(), computer.name),
            body: "Decisions needed".to_owned(),
        }];
    }
    let snapshot = &computer.snapshot;
    snapshot
        .open_cards
        .iter()
        .filter(|card| new.contains(&card.id))
        .map(|card| {
            let key = snapshot
                .task_keys
                .iter()
                .find(|key| key.task_id == card.task_id);
            let waiting = WaitingCard {
                purpose: card.purpose,
                task_key: key.map_or_else(|| "??".to_owned(), |key| key.key.clone()),
                title: card.title.clone(),
            };
            notice(&waiting, Some(&computer.name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crewdeck_types::{Card, CardPurpose, TaskId, TaskKey};

    use super::*;

    fn card(task_id: TaskId, title: &str, shape: CardShape) -> Card {
        Card {
            id: CardId::new(),
            task_id,
            title: title.to_owned(),
            body_html: String::new(),
            shape,
            purpose: CardPurpose::Decision,
            remember_command: None,
            created_at_ms: 0,
            resolved_at_ms: None,
            together: Vec::new(),
        }
    }

    fn question() -> CardShape {
        CardShape::Decision {
            options: Vec::new(),
            answer: None,
            expired_at_ms: None,
        }
    }

    fn computer(id: ComputerId, task_id: TaskId, open_cards: Vec<Card>) -> OtherComputer {
        OtherComputer {
            id,
            name: "mac-mini".to_owned(),
            reachable: true,
            seen_at_ms: 0,
            snapshot: Snapshot {
                last_seq: 0,
                projects: Vec::new(),
                tasks: Vec::new(),
                task_keys: vec![TaskKey {
                    task_id,
                    key: "HA-3".to_owned(),
                }],
                open_cards,
                activity: Vec::new(),
                exchange: None,
            },
        }
    }

    #[test]
    fn a_new_card_is_named_once_with_its_computer_and_an_added_computer_starts_quiet() {
        let (id, task) = (ComputerId::new(), TaskId::new());
        let mut known = KnownCards::new();
        let old = card(task, "Old?", question());
        let first = computer(id, task, vec![old.clone()]);
        assert!(new_notices(&mut known, &[first]).is_empty());

        let new = card(task, "Which database?", question());
        let note = card(task, "Just a note", CardShape::Note);
        let next = [computer(id, task, vec![old, new, note])];
        let notices = new_notices(&mut known, &next);
        assert_eq!(
            notices,
            [Notice {
                title: "HA-3 on mac-mini: Which database?".to_owned(),
                body: "Decision needed".to_owned(),
            }]
        );
        assert!(new_notices(&mut known, &next).is_empty());
    }

    #[test]
    fn many_new_cards_make_one_notice_and_a_removed_computer_is_forgotten() {
        let (id, task) = (ComputerId::new(), TaskId::new());
        let mut known = KnownCards::from([(id, HashSet::new())]);
        let cards = (0..4)
            .map(|number| card(task, &format!("Question {number}"), question()))
            .collect();
        let notices = new_notices(&mut known, &[computer(id, task, cards)]);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title, "4 new cards on mac-mini");
        assert!(new_notices(&mut known, &[]).is_empty());
        assert!(known.is_empty());
    }
}

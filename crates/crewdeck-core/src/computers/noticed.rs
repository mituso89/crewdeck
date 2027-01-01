use crewdeck_store::WaitingCard;
use crewdeck_types::{Card, CardPurpose, NoticedCard, Snapshot, TaskState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCards {
    pub computer: String,
    pub cards: Vec<WaitingCard>,
}

pub(super) fn is_noticed(noticed: &[NoticedCard], card: &NoticedCard) -> bool {
    noticed.iter().any(|known| known.mark == card.mark)
}

pub(super) fn needing_notice(snapshot: &Snapshot) -> impl Iterator<Item = (&Card, NoticedCard)> {
    snapshot.open_cards.iter().filter_map(|card| {
        let marked = snapshot
            .notice_marks
            .iter()
            .find(|marked| marked.card_id == card.id)?;
        let noticed = NoticedCard {
            mark: marked.mark,
            task_id: card.task_id,
            purpose: card.purpose,
        };
        Some((card, noticed))
    })
}

pub(super) fn noticed_after(
    earlier: Option<&[NoticedCard]>,
    snapshot: &Snapshot,
) -> Vec<NoticedCard> {
    let open: Vec<NoticedCard> = needing_notice(snapshot).map(|(_, card)| card).collect();
    let Some(earlier) = earlier else {
        return open;
    };
    earlier
        .iter()
        .filter(|card| is_noticed(&open, card) || can_be_posted_again(card, snapshot))
        .copied()
        .collect()
}

fn can_be_posted_again(card: &NoticedCard, snapshot: &Snapshot) -> bool {
    card.purpose == CardPurpose::Merge
        && snapshot.tasks.iter().any(|task| {
            task.id == card.task_id
                && !matches!(
                    task.state,
                    TaskState::Done | TaskState::Failed | TaskState::Cancelled
                )
        })
}

pub(super) fn waiting_card(card: &Card, snapshot: &Snapshot) -> WaitingCard {
    let key = snapshot
        .task_keys
        .iter()
        .find(|key| key.task_id == card.task_id);
    WaitingCard {
        purpose: card.purpose,
        task_key: key.map_or_else(|| "??".to_owned(), |key| key.key.clone()),
        title: card.title.clone(),
    }
}

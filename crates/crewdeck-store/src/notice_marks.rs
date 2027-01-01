use std::borrow::Cow;

use crewdeck_types::{
    Card, CardId, CardPurpose, CardShape, NoticeMark, PullRequestNeed, TaskEvent, TaskEventKind,
    second_target_events,
};
use rusqlite::Connection;

use crate::{Result, queries};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NeedingCard {
    pub card_id: CardId,
    pub need: PullRequestNeed,
    pub head: String,
}

impl NeedingCard {
    pub(crate) fn needs_the_same(&self, need: PullRequestNeed, head: &str) -> bool {
        self.need == need && self.head == head
    }

    fn of(event: &TaskEvent) -> Option<Self> {
        match &event.kind {
            TaskEventKind::PullRequestMergeCardPosted {
                card_id,
                head,
                need: Some(need),
                ..
            } => Some(Self {
                card_id: *card_id,
                need: *need,
                head: head.clone(),
            }),
            _ => None,
        }
    }
}

pub(crate) fn needing_cards(events: &[TaskEvent], on_second_target: bool) -> Vec<NeedingCard> {
    let events = if on_second_target {
        Cow::Owned(second_target_events(events))
    } else {
        Cow::Borrowed(events)
    };
    events.iter().filter_map(NeedingCard::of).collect()
}

pub(crate) fn of_open_cards(conn: &Connection, cards: &[Card]) -> Result<Vec<NoticeMark>> {
    let mut marks = Vec::new();
    for card in cards {
        if matches!(card.shape, CardShape::Note) {
            continue;
        }
        let mark = if card.purpose == CardPurpose::Merge {
            merge_card_mark(
                &queries::pull_request_card_events(conn, card.task_id)?,
                card.id,
            )
        } else {
            Some(card.id)
        };
        marks.extend(mark.map(|mark| NoticeMark {
            card_id: card.id,
            mark,
        }));
    }
    Ok(marks)
}

fn merge_card_mark(events: &[TaskEvent], id: CardId) -> Option<CardId> {
    let posted =
        events
            .iter()
            .enumerate()
            .find_map(|(index, event)| match event.kind.on_any_target() {
                TaskEventKind::PullRequestMergeCardPosted {
                    card_id,
                    head,
                    need,
                    ..
                } if *card_id == id => Some((index, head, *need)),
                _ => None,
            });
    let Some((index, head, need)) = posted else {
        return Some(id);
    };
    let need = need?;
    let on_second_target = matches!(events[index].kind, TaskEventKind::OnSecondTarget { .. });
    let first = needing_cards(&events[..index], on_second_target)
        .into_iter()
        .rev()
        .take_while(|card| card.needs_the_same(need, head))
        .last();
    Some(first.map_or(id, |card| card.card_id))
}

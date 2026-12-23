use std::sync::Arc;

use crewdeck_store::Store;
use crewdeck_types::{
    CardId, CommandError, MergeReview, TaskEvent, TaskEventKind, latest_review_at,
};

use crate::read;

pub async fn merge_review(
    store: &Arc<Store>,
    card_id: CardId,
) -> Result<Option<MergeReview>, CommandError> {
    read(store, move |reader| {
        let Some(card) = reader.card(card_id)? else {
            return Ok(None);
        };
        let events = reader.events(card.task_id)?;
        let Some(head) = offered_head(&events, card_id) else {
            return Ok(None);
        };
        let review = latest_review_at(&events, head).map(|(_, review)| review);
        Ok(Some(MergeReview {
            head: head.to_owned(),
            reviewed: review.is_some(),
            findings: review
                .map(|review| review.findings.clone())
                .unwrap_or_default(),
        }))
    })
    .await
}

fn offered_head(events: &[TaskEvent], card_id: CardId) -> Option<&str> {
    events.iter().find_map(|event| match &event.kind {
        TaskEventKind::LocalMergeCardPosted {
            card_id: posted,
            head,
            ..
        } if *posted == card_id => Some(head.as_str()),
        _ => None,
    })
}

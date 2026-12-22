use std::sync::{Arc, Mutex};

use crewdeck_inbox::Inbox;
use crewdeck_store::Store;
use crewdeck_types::{InboxMessage, InboxMessageBody, InboxRecipient, TaskId};
use tokio::sync::watch;

use crate::backend::escape_html;
use crate::{Error, Result, lock};

pub const UNHANDLED_CARD_TITLE: &str = "The assistant could not handle this";
pub const INTERRUPTED_CARD_TITLE: &str = "The assistant hit an error during this work";
pub(crate) async fn report_unhandled(
    store: &Arc<Store>,
    message: &InboxMessage,
    reason: &str,
) -> Result<()> {
    let body = format!(
        "<p>The assistant could not handle this message.</p><p>{}</p>",
        escape_html(reason)
    );
    let cards = store
        .writer()
        .report_unhandled_assistant_message(message.id, UNHANDLED_CARD_TITLE, body, reason)
        .await?;
    if cards.is_empty() {
        tracing::error!(
            message_id = %message.id,
            %reason,
            "the assistant could not handle a message that belongs to no task"
        );
    }
    Ok(())
}

pub(crate) async fn report_interrupted(
    store: &Arc<Store>,
    message: &InboxMessage,
    tasks: &[TaskId],
    reason: &str,
) -> Result<()> {
    let body = format!(
        "<p>The assistant hit an error after starting this work, so it did not try this message again.</p><p>{}</p>",
        escape_html(reason)
    );
    store
        .writer()
        .report_interrupted_assistant_message(
            message.id,
            tasks.to_vec(),
            INTERRUPTED_CARD_TITLE,
            body,
        )
        .await?;
    Ok(())
}

pub(crate) async fn report_while_unavailable(
    store: Arc<Store>,
    reason: String,
    mut shutdown: watch::Receiver<bool>,
    terminal: Arc<Mutex<Option<Error>>>,
) {
    let mut inbox_changes = store.subscribe_inbox();
    loop {
        if let Err(error) = report_user_messages(&store, &reason).await {
            let mut terminal = lock(&terminal);
            if terminal.is_none() {
                *terminal = Some(error);
            }
            return;
        }
        tokio::select! {
            changed = inbox_changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = shutdown.changed() => {
                let _ = changed;
                return;
            }
        }
    }
}

async fn report_user_messages(store: &Arc<Store>, reason: &str) -> Result<()> {
    if store.is_closed() {
        return Err(crewdeck_store::Error::Closed.into());
    }
    let pending = Inbox::new(Arc::clone(store))
        .unacknowledged(&InboxRecipient::Assistant)
        .await?;
    for message in pending.iter().filter(|message| is_from_user(message)) {
        report_unhandled(store, message, reason).await?;
    }
    Ok(())
}

fn is_from_user(message: &InboxMessage) -> bool {
    matches!(
        message.body,
        InboxMessageBody::UserMessage { .. }
            | InboxMessageBody::UserText { .. }
            | InboxMessageBody::TaskStartedAgain { .. }
    )
}

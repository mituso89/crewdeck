use std::sync::{Arc, Mutex};

use crewdeck_inbox::Inbox;
use crewdeck_store::Store;
use crewdeck_types::{
    CardShape, InboxMessage, InboxMessageBody, InboxRecipient, TaskId, TaskState,
};
use tokio::sync::watch;

use crate::backend::escape_html;
use crate::{Error, Result, lock};

pub const UNHANDLED_CARD_TITLE: &str = "The first mate could not handle this";
pub const INTERRUPTED_CARD_TITLE: &str = "The first mate hit an error during this work";
const TASK_TITLE_LIMIT: usize = 80;

pub(crate) async fn report_unhandled(
    store: &Arc<Store>,
    message: &InboxMessage,
    reason: &str,
) -> Result<()> {
    let tasks = message_tasks(store, message, reason).await?;
    let body = format!(
        "<p>The first mate could not handle this message.</p><p>{}</p>",
        escape_html(reason)
    );
    post_notes(store, &tasks, message, UNHANDLED_CARD_TITLE, &body, reason).await?;
    Inbox::new(Arc::clone(store))
        .acknowledge(message.id)
        .await?;
    Ok(())
}

pub(crate) async fn report_interrupted(
    store: &Arc<Store>,
    message: &InboxMessage,
    tasks: &[TaskId],
    reason: &str,
) -> Result<()> {
    let body = format!(
        "<p>The first mate hit an error after starting this work, so it did not try this message again.</p><p>{}</p>",
        escape_html(reason)
    );
    post_notes(store, tasks, message, INTERRUPTED_CARD_TITLE, &body, reason).await?;
    Inbox::new(Arc::clone(store))
        .acknowledge(message.id)
        .await?;
    Ok(())
}

async fn message_tasks(
    store: &Arc<Store>,
    message: &InboxMessage,
    reason: &str,
) -> Result<Vec<TaskId>> {
    let writer = store.writer();
    let tasks = match &message.body {
        InboxMessageBody::UserMessage { project_id, text } => {
            let reader_store = Arc::clone(store);
            let message_id = message.id;
            let existing = tokio::task::spawn_blocking(move || {
                reader_store.reader()?.tasks_from_message(message_id)
            })
            .await??;
            if existing.is_empty() {
                let (task, _) = writer
                    .create_task_from_message(
                        *project_id,
                        request_title(text),
                        text.clone(),
                        message.id,
                    )
                    .await?;
                if task.state == TaskState::Queued {
                    writer
                        .transition_task(task.id, TaskState::Cancelled, Some(reason.to_owned()))
                        .await?;
                }
                vec![task.id]
            } else {
                existing.into_iter().map(|task| task.id).collect()
            }
        }
        InboxMessageBody::DecisionAnswered { task_id, .. } => vec![*task_id],
        InboxMessageBody::CrewReport { session_id, .. }
        | InboxMessageBody::CardPosted { session_id, .. }
        | InboxMessageBody::StatusReported { session_id, .. }
        | InboxMessageBody::PermissionRequested { session_id, .. }
        | InboxMessageBody::SessionDied { session_id, .. } => {
            let store = Arc::clone(store);
            let session_id = *session_id;
            tokio::task::spawn_blocking(move || store.reader()?.session(session_id))
                .await??
                .map(|session| session.task_id)
                .into_iter()
                .collect()
        }
        InboxMessageBody::UserText { .. } | InboxMessageBody::TimerFired { .. } => Vec::new(),
    };
    Ok(tasks)
}

async fn post_notes(
    store: &Arc<Store>,
    tasks: &[TaskId],
    message: &InboxMessage,
    title: &str,
    body: &str,
    reason: &str,
) -> Result<()> {
    if tasks.is_empty() {
        tracing::error!(
            message_id = %message.id,
            %reason,
            "the first mate could not handle a message that belongs to no task"
        );
    }
    for task_id in tasks {
        store
            .writer()
            .emit_card(*task_id, title, body, CardShape::Note)
            .await?;
    }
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
        .unacknowledged(&InboxRecipient::FirstMate)
        .await?;
    for message in pending.iter().filter(|message| is_from_user(message)) {
        report_unhandled(store, message, reason).await?;
    }
    Ok(())
}

fn is_from_user(message: &InboxMessage) -> bool {
    matches!(
        message.body,
        InboxMessageBody::UserMessage { .. } | InboxMessageBody::UserText { .. }
    )
}

fn request_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("A request");
    let mut title: String = line.chars().take(TASK_TITLE_LIMIT).collect();
    if line.chars().count() > TASK_TITLE_LIMIT {
        title.push_str("...");
    }
    title
}

#[cfg(test)]
mod tests {
    use super::request_title;

    #[test]
    fn a_request_title_is_the_first_line_cut_to_a_readable_length() {
        assert_eq!(request_title("\n  fix the build  \nmore"), "fix the build");
        let long = "a".repeat(100);
        assert_eq!(request_title(&long), format!("{}...", "a".repeat(80)));
    }
}

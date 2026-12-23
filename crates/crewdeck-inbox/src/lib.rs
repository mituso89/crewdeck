use std::sync::Arc;

use crewdeck_store::{AssistantAction, MessageContent, Store};
use crewdeck_types::{
    AgentSessionId, Clock, FiredTimer, InboxMessage, InboxMessageId, InboxRecipient, Timer,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

const TIMER_RETRY_DELAY_MS: i64 = 1_000;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Store(#[from] crewdeck_store::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
}

#[derive(Clone)]
pub struct Inbox {
    store: Arc<Store>,
}

impl Inbox {
    #[must_use]
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    #[must_use]
    pub fn clock(&self) -> Arc<dyn Clock> {
        self.store.clock()
    }

    pub async fn post_user_text(
        &self,
        recipient: InboxRecipient,
        content: impl Into<MessageContent>,
    ) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .post_user_text(recipient, content)
            .await?)
    }

    pub async fn steer_crew_session(
        &self,
        session_id: AgentSessionId,
        content: impl Into<MessageContent>,
    ) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .steer_session(session_id, content)
            .await?)
    }

    pub async fn steer_crew_session_with_action(
        &self,
        session_id: AgentSessionId,
        content: impl Into<MessageContent>,
        action: Option<AssistantAction>,
    ) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .steer_session_with_action(session_id, content, action)
            .await?)
    }

    pub async fn post_crew_report(
        &self,
        recipient: InboxRecipient,
        reporting_session_id: AgentSessionId,
        report: impl Into<String>,
    ) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .post_crew_report(recipient, reporting_session_id, report)
            .await?)
    }

    pub async fn oldest_unacknowledged(
        &self,
        recipient: &InboxRecipient,
    ) -> Result<Option<InboxMessage>> {
        let store = Arc::clone(&self.store);
        let recipient = recipient.clone();
        let message = tokio::task::spawn_blocking(move || {
            store
                .reader()?
                .oldest_unacknowledged_inbox_message(&recipient)
        })
        .await??;
        Ok(message)
    }

    pub async fn unacknowledged(&self, recipient: &InboxRecipient) -> Result<Vec<InboxMessage>> {
        let store = Arc::clone(&self.store);
        let recipient = recipient.clone();
        let messages = tokio::task::spawn_blocking(move || {
            store.reader()?.unacknowledged_inbox_messages(&recipient)
        })
        .await??;
        Ok(messages)
    }

    #[expect(
        clippy::map_err_ignore,
        reason = "a closed inbox channel carries no cause beyond Error::Closed"
    )]
    pub async fn wait_for_message(&self, recipient: &InboxRecipient) -> Result<InboxMessage> {
        let mut inbox_changes = self.store.subscribe_inbox();
        loop {
            if self.store.is_closed() {
                return Err(crewdeck_store::Error::Closed.into());
            }
            if let Some(message) = self.oldest_unacknowledged(recipient).await? {
                return Ok(message);
            }
            inbox_changes
                .changed()
                .await
                .map_err(|_| crewdeck_store::Error::Closed)?;
        }
    }

    pub async fn acknowledge(&self, message_id: InboxMessageId) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .acknowledge_inbox_message(message_id)
            .await?)
    }

    pub async fn acknowledge_with_reply(
        &self,
        message_id: InboxMessageId,
        reply: Option<String>,
    ) -> Result<InboxMessage> {
        Ok(self
            .store
            .writer()
            .acknowledge_inbox_message_with_reply(message_id, reply)
            .await?)
    }

    pub async fn acknowledge_with_crew_report(
        &self,
        message_id: InboxMessageId,
        reporting_session_id: AgentSessionId,
        report: impl Into<String>,
    ) -> Result<(InboxMessage, InboxMessage)> {
        Ok(self
            .store
            .writer()
            .acknowledge_with_crew_report(message_id, reporting_session_id, report)
            .await?)
    }

    pub async fn schedule_timer(
        &self,
        recipient: InboxRecipient,
        wake_at_ms: i64,
        payload: impl Into<String>,
    ) -> Result<Timer> {
        let timer = self
            .store
            .writer()
            .schedule_timer(recipient, wake_at_ms, payload)
            .await?;
        Ok(timer)
    }

    pub async fn fire_due_timers(&self) -> Result<Vec<FiredTimer>> {
        Ok(self.store.writer().fire_due_timers().await?)
    }

    async fn next_timer_wake_at_ms(&self) -> Result<Option<i64>> {
        let store = Arc::clone(&self.store);
        let wake_at =
            tokio::task::spawn_blocking(move || store.reader()?.next_timer_wake_at_ms()).await??;
        Ok(wake_at)
    }

    #[must_use]
    pub fn start_timer_driver(&self) -> TimerDriver {
        let shutdown = Arc::new(Notify::new());
        let handle = tokio::spawn(timer_loop(self.clone(), Arc::clone(&shutdown)));
        TimerDriver {
            shutdown,
            handle: Some(handle),
        }
    }
}

pub struct TimerDriver {
    shutdown: Arc<Notify>,
    handle: Option<JoinHandle<()>>,
}

impl TimerDriver {
    pub async fn shutdown(mut self) -> Result<()> {
        self.shutdown.notify_one();
        if let Some(handle) = self.handle.take() {
            handle.await?;
        }
        Ok(())
    }
}

impl Drop for TimerDriver {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

async fn timer_loop(inbox: Inbox, shutdown: Arc<Notify>) {
    let clock = inbox.clock();
    let mut timer_changes = inbox.store.subscribe_timers();
    loop {
        let wake_at_ms = match fire_and_find_next_wake(&inbox).await {
            Ok(wake_at_ms) => wake_at_ms,
            Err(_) if inbox.store.is_closed() => return,
            Err(error) => {
                tracing::warn!(%error, "timer driver failed, retrying");
                Some(clock.now_ms().saturating_add(TIMER_RETRY_DELAY_MS))
            }
        };
        let sleep = async {
            match wake_at_ms {
                Some(wake_at_ms) => clock.sleep_until(wake_at_ms).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            _ = timer_changes.changed() => {}
            () = shutdown.notified() => return,
        }
    }
}

async fn fire_and_find_next_wake(inbox: &Inbox) -> Result<Option<i64>> {
    inbox.fire_due_timers().await?;
    inbox.next_timer_wake_at_ms().await
}

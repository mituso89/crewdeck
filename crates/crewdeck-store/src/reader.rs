use crewdeck_types::{
    AgentSession, AgentSessionId, Card, CardId, Conversation, InboxMessage, InboxMessageId,
    InboxRecipient, KeyboardView, Project, ProjectId, RememberedCommand, Schedule, ScheduleId,
    Snapshot, Task, TaskEvent, TaskId, TaskKey, TaskRecord,
};
use std::cmp::Ordering;
use std::path::Path;

use rusqlite::Connection;

use crate::{
    AssistantAction, Error, Result, SCHEMA_VERSION, StoredAssistantSession, StoredSettings,
    WaitingCard, attachments, notice_marks, queries,
};

#[derive(Debug)]
pub struct Reader {
    pub(crate) conn: Connection,
}

impl Reader {
    pub(crate) fn new(conn: Connection) -> Self {
        Self { conn }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = crate::open_read_only(path.as_ref())?;
        let found: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match found.cmp(&SCHEMA_VERSION) {
            Ordering::Equal => Ok(Self::new(conn)),
            Ordering::Greater => Err(Error::DatabaseTooNew {
                found,
                known: SCHEMA_VERSION,
            }),
            Ordering::Less => Err(Error::DatabaseTooOld {
                found,
                known: SCHEMA_VERSION,
            }),
        }
    }

    pub fn project(&self, id: ProjectId) -> Result<Option<Project>> {
        queries::project(&self.conn, id)
    }

    pub fn settings(&self) -> Result<StoredSettings> {
        queries::settings(&self.conn)
    }

    pub fn remembered_commands(&self) -> Result<Vec<RememberedCommand>> {
        queries::remembered_commands(&self.conn)
    }

    pub fn keyboard(&self) -> Result<KeyboardView> {
        queries::keyboard(&self.conn)
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        queries::projects(&self.conn)
    }

    pub fn task(&self, id: TaskId) -> Result<Option<Task>> {
        queries::task(&self.conn, id)
    }

    pub fn tasks(&self, project_id: ProjectId) -> Result<Vec<Task>> {
        queries::tasks(&self.conn, project_id)
    }

    pub fn all_tasks(&self) -> Result<Vec<Task>> {
        queries::all_tasks(&self.conn)
    }

    pub fn tasks_from_message(&self, origin: InboxMessageId) -> Result<Vec<Task>> {
        queries::tasks_from_message(&self.conn, origin)
    }

    pub fn assistant_actions(&self, message_id: InboxMessageId) -> Result<Vec<AssistantAction>> {
        queries::assistant_actions(&self.conn, message_id)
    }

    pub fn events(&self, task_id: TaskId) -> Result<Vec<TaskEvent>> {
        queries::events(&self.conn, task_id)
    }

    pub fn card(&self, id: CardId) -> Result<Option<Card>> {
        queries::card(&self.conn, id)
    }

    pub fn cards(&self, task_id: TaskId) -> Result<Vec<Card>> {
        queries::cards(&self.conn, task_id)
    }

    pub fn open_decisions(&self, task_id: TaskId) -> Result<Vec<Card>> {
        queries::open_decisions(&self.conn, task_id)
    }

    pub fn open_cards(&self) -> Result<Vec<Card>> {
        queries::open_cards(&self.conn)
    }

    pub fn unnoticed_cards(&self) -> Result<Vec<WaitingCard>> {
        queries::unnoticed_cards(&self.conn)
    }

    pub fn local_crewmates_working(&self, since_ms: i64) -> Result<bool> {
        queries::local_crewmates_working(&self.conn, since_ms)
    }

    pub fn cloud_reload_session(&self, card_id: CardId) -> Result<Option<AgentSessionId>> {
        queries::cloud_reload_session(&self.conn, card_id)
    }

    pub fn session(&self, id: AgentSessionId) -> Result<Option<AgentSession>> {
        queries::session(&self.conn, id)
    }

    pub fn sessions(&self, task_id: TaskId) -> Result<Vec<AgentSession>> {
        queries::sessions(&self.conn, task_id)
    }

    pub fn session_model_identities(
        &self,
        task_id: TaskId,
    ) -> Result<crewdeck_types::SessionModels> {
        queries::session_model_identities(&self.conn, task_id)
    }

    pub fn open_sessions(&self) -> Result<Vec<AgentSession>> {
        queries::open_sessions(&self.conn)
    }

    pub fn assistant_session(&self) -> Result<Option<StoredAssistantSession>> {
        queries::assistant_session(&self.conn)
    }

    pub fn oldest_unacknowledged_inbox_message(
        &self,
        recipient: &InboxRecipient,
    ) -> Result<Option<InboxMessage>> {
        queries::oldest_unacknowledged_inbox_message(&self.conn, recipient)
    }

    pub fn unacknowledged_inbox_messages(
        &self,
        recipient: &InboxRecipient,
    ) -> Result<Vec<InboxMessage>> {
        queries::unacknowledged_inbox_messages(&self.conn, recipient)
    }

    pub fn has_acknowledged_inbox_message(&self, recipient: &InboxRecipient) -> Result<bool> {
        queries::has_acknowledged_inbox_message(&self.conn, recipient)
    }

    pub fn schedules(&self) -> Result<Vec<Schedule>> {
        queries::schedules(&self.conn)
    }

    pub fn schedule(&self, id: ScheduleId) -> Result<Option<Schedule>> {
        queries::schedule(&self.conn, id)
    }

    pub fn next_timer_wake_at_ms(&self) -> Result<Option<i64>> {
        queries::next_timer_wake_at_ms(&self.conn)
    }

    pub fn no_project_yet(&self) -> Result<bool> {
        queries::no_project_yet(&self.conn)
    }

    pub fn last_seq(&self) -> Result<i64> {
        queries::last_event_seq(&self.conn)
    }

    pub fn task_record(&self, task_id: TaskId) -> Result<Option<TaskRecord>> {
        let tx = self.conn.unchecked_transaction()?;
        let Some(task) = queries::task(&tx, task_id)? else {
            return Ok(None);
        };
        let record = TaskRecord {
            task,
            cards: queries::cards(&tx, task_id)?,
            events: queries::events(&tx, task_id)?,
            sessions: queries::sessions(&tx, task_id)?,
            messages: queries::session_messages(&tx, task_id)?,
            started_again_as: queries::tasks_started_from(&tx, task_id)?
                .into_iter()
                .chain(queries::tasks_moved_from(&tx, task_id)?)
                .map(|task| task.id)
                .collect(),
            attachments: attachments::of_task(&tx, task_id)?,
            sent_attachments: attachments::sent_of_task(&tx, task_id)?,
        };
        tx.commit()?;
        Ok(Some(record))
    }

    pub fn snapshot(&self) -> Result<Snapshot> {
        let tx = self.conn.unchecked_transaction()?;
        let projects = queries::projects(&tx)?;
        let tasks = queries::task_summaries(&tx)?;
        let task_keys = tasks
            .iter()
            .filter_map(|task| {
                let project = projects
                    .iter()
                    .find(|project| project.id == task.project_id)?;
                Some(TaskKey {
                    task_id: task.id,
                    key: project.task_key(task.number),
                })
            })
            .collect();
        let open_cards = queries::open_cards(&tx)?;
        let snapshot = Snapshot {
            last_seq: queries::last_event_seq(&tx)?,
            projects,
            tasks,
            task_keys,
            notice_marks: notice_marks::of_open_cards(&tx, &open_cards)?,
            open_cards,
            activity: queries::recent_events(&tx, 50)?,
            exchange: queries::latest_exchange(&tx)?,
        };
        tx.commit()?;
        Ok(snapshot)
    }

    pub fn conversation(&self, limit: i64) -> Result<Conversation> {
        let tx = self.conn.unchecked_transaction()?;
        let mut messages = queries::recent_exchanges(&tx, limit)?;
        let mut cards = queries::recent_cards(&tx, limit)?;
        tx.commit()?;
        let full = |len: usize| usize::try_from(limit).is_ok_and(|limit| len >= limit);
        let message_start = full(messages.len())
            .then(|| messages.iter().map(|message| message.sent_at_ms).min())
            .flatten();
        let card_start = full(cards.len())
            .then(|| cards.iter().map(|card| card.created_at_ms).min())
            .flatten();
        if let Some(start) = message_start.max(card_start) {
            messages.retain(|message| message.sent_at_ms >= start);
            cards.retain(|card| card.created_at_ms >= start);
        }
        Ok(Conversation { messages, cards })
    }
}

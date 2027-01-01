use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock};

use crewdeck_types::{ProjectId, TaskId};
use schemars::JsonSchema;
use serde::Deserialize;

pub const TICKET_MAX: u64 = i32::MAX as u64;

#[derive(Debug, Clone)]
pub enum TicketCall {
    Read {
        project_id: Option<ProjectId>,
        ticket: u64,
    },
    Link {
        task_id: TaskId,
        ticket: u64,
    },
    Comment {
        task_id: TaskId,
        ticket: Option<u64>,
        text: String,
    },
    ChangeState {
        task_id: TaskId,
        ticket: Option<u64>,
        state: String,
    },
    Create {
        task_id: TaskId,
        kind: String,
        title: String,
        description: String,
        iteration: Option<String>,
    },
}

pub type TicketReading<'a> =
    Pin<Box<dyn Future<Output = Result<serde_json::Value, String>> + Send + 'a>>;

pub trait TicketReader: Send + Sync + 'static {
    fn read_ticket(&self, task_id: TaskId, ticket: Option<u64>) -> TicketReading<'_>;
}

#[derive(Clone, Default)]
pub(crate) struct TicketSlot(Arc<RwLock<Option<Arc<dyn TicketReader>>>>);

impl fmt::Debug for TicketSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TicketSlot")
    }
}

impl TicketSlot {
    pub(crate) fn set(&self, reader: Arc<dyn TicketReader>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(reader);
    }

    pub(crate) fn get(&self) -> Option<Arc<dyn TicketReader>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub(crate) fn checked(ticket: u64) -> Result<u64, String> {
    if (1..=TICKET_MAX).contains(&ticket) {
        Ok(ticket)
    } else {
        Err(format!("{ticket} is not the number of a ticket"))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReadOwnTicketInput {
    pub(crate) ticket: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReadTicketInput {
    pub(crate) project_id: Option<String>,
    pub(crate) ticket: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct LinkTicketInput {
    pub(crate) task_id: String,
    pub(crate) ticket: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CommentOnTicketInput {
    pub(crate) task_id: String,
    pub(crate) ticket: Option<u64>,
    pub(crate) text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChangeTicketStateInput {
    pub(crate) task_id: String,
    pub(crate) ticket: Option<u64>,
    pub(crate) state: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CreateTicketInput {
    pub(crate) task_id: String,
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) iteration: Option<String>,
}

use crewdeck_forge::{CommentStep, Error, TicketAnswer, TicketOutcome, Tickets};
use crewdeck_mcp::{AssistantToolError, TicketCall};
use crewdeck_store::{AssistantAction, TicketWrite};
use crewdeck_types::{
    CardId, InboxMessageId, ProjectId, TaskId, TicketWriteKind, TicketWriteResult,
};
use serde_json::{Value, json};

use crate::backend::{ActionKind, TurnAction};

const LOOKS_AGAIN: &str = "It is not known yet whether this reached Azure DevOps. crewdeck looks at the ticket again by itself and writes the result into the task's history. Do not ask for it a second time.";
pub(crate) const WHEN_TO_TRY_AGAIN: &str = "If it was refused because nothing may leave this computer yet, crewdeck tells you when to try again; for any other reason the user can ask for it again";
const NOT_SENT_AGAIN: &str = "already sent earlier for this message, not sent again";
const CARD_GUIDANCE: &str = "crewdeck shows the user a card with exactly what would be sent. Nothing is sent before they say yes. A message brings you the answer; do not settle the task before that, because settling ends the open card.";

pub(crate) struct Turn {
    pub(crate) message_id: Option<InboxMessageId>,
    pub(crate) project_id: Option<ProjectId>,
}

pub(crate) struct Done {
    pub(crate) result: Result<Value, AssistantToolError>,
    pub(crate) action: Option<TurnAction>,
}

fn refused(error: &Error) -> AssistantToolError {
    AssistantToolError::Refused(error.to_string())
}

pub(crate) async fn call(
    tickets: &Tickets,
    call: TicketCall,
    turn: &Turn,
    journal: impl Fn(TaskId, &ActionKind) -> Option<AssistantAction>,
) -> Result<Done, AssistantToolError> {
    let asked_kind = |title: &str| ActionKind::PostedCard {
        title: title.to_owned(),
    };
    let (task_id, outcome) = match call {
        TicketCall::Read { project_id, ticket } => {
            let project_id = project_id
                .or(turn.project_id)
                .ok_or_else(|| AssistantToolError::Refused("projectId is required".to_owned()))?;
            let result = tickets.read(project_id, ticket).await;
            return Ok(Done {
                result: result.map_err(|error| refused(&error)),
                action: None,
            });
        }
        TicketCall::Link { task_id, ticket } => {
            let kind = ActionKind::LinkedTicket { ticket };
            let linked = tickets
                .link(task_id, turn.message_id, ticket, journal(task_id, &kind))
                .await
                .map_err(|error| refused(&error))?;
            return Ok(Done {
                result: Ok(json!({ "linked": linked })),
                action: Some(confirmed(task_id, kind)),
            });
        }
        TicketCall::Comment {
            task_id,
            ticket,
            text,
        } => {
            let action = |step: CommentStep<'_>| {
                let kind = match step {
                    CommentStep::Saved(write) => ActionKind::CommentedOnTicket {
                        write,
                        result: None,
                    },
                    CommentStep::Asked(title) => asked_kind(title),
                };
                journal(task_id, &kind)
            };
            (
                task_id,
                tickets.comment(task_id, ticket, &text, action).await,
            )
        }
        TicketCall::ChangeState {
            task_id,
            ticket,
            state,
        } => {
            let action = |title: &str| journal(task_id, &asked_kind(title));
            (
                task_id,
                tickets.change_state(task_id, ticket, &state, action).await,
            )
        }
        TicketCall::Create {
            task_id,
            kind,
            title,
            description,
            iteration,
        } => {
            let action = |title: &str| journal(task_id, &asked_kind(title));
            let created = tickets
                .create(
                    task_id,
                    &kind,
                    &title,
                    &description,
                    iteration.as_deref(),
                    action,
                )
                .await;
            (task_id, created)
        }
    };
    let (write, is_repeat) = match outcome.map_err(|error| refused(&error))? {
        TicketOutcome::Asked(card) => {
            let kind = asked_kind(&card.title);
            return Ok(Done {
                result: Ok(json!({
                    "card": { "id": card.id, "title": card.title },
                    "waitingFor": "answer",
                    "next": CARD_GUIDANCE,
                })),
                action: Some(confirmed(task_id, kind)),
            });
        }
        TicketOutcome::Ended(write) | TicketOutcome::Unclear(write) => (write, false),
        TicketOutcome::Repeated(write) => (write, true),
    };
    let kind = ActionKind::CommentedOnTicket {
        write: write.id,
        result: write.result,
    };
    Ok(Done {
        result: told(&write, is_repeat),
        action: Some(confirmed(task_id, kind)),
    })
}

fn told(write: &TicketWrite, is_repeat: bool) -> Result<Value, AssistantToolError> {
    match (write.result, is_repeat) {
        (Some(TicketWriteResult::Sent), false) => {
            Ok(json!({ "sent": true, "ticket": write.ticket }))
        }
        (Some(TicketWriteResult::Sent), true) => {
            Ok(json!({ "sent": false, "ticket": write.ticket, "reason": NOT_SENT_AGAIN }))
        }
        (None, false) => Ok(json!({ "sent": "unknown", "next": LOOKS_AGAIN })),
        (None, true) => {
            Ok(json!({ "sent": "unknown", "reason": NOT_SENT_AGAIN, "next": LOOKS_AGAIN }))
        }
        (Some(TicketWriteResult::Refused | TicketWriteResult::Failed), _) => {
            let detail = write.detail.as_deref().unwrap_or_default();
            Err(AssistantToolError::Refused(format!(
                "the comment is not on the ticket: {detail}. crewdeck does not send it again for this message. Tell the user. {WHEN_TO_TRY_AGAIN}"
            )))
        }
    }
}

fn confirmed(task_id: TaskId, kind: ActionKind) -> TurnAction {
    TurnAction {
        task_id,
        kind,
        confirmed: true,
    }
}

pub(crate) async fn answer(tickets: &Tickets, card_id: CardId) -> Option<String> {
    match tickets.answer_card(card_id).await {
        Ok(answer) => answer.as_ref().map(news),
        Err(error) => {
            tracing::warn!(%error, %card_id, "an answered ticket card could not be carried out");
            Some(format!(
                "crewdeck could not carry this out: {error}. Use read_state to see the task's history, and tell the user."
            ))
        }
    }
}

fn news(answer: &TicketAnswer) -> String {
    let write = &answer.write;
    let detail = write.detail.as_deref().unwrap_or_default();
    let ticket = write.ticket.map_or_else(
        || "the ticket".to_owned(),
        |ticket| format!("ticket {ticket}"),
    );
    let address = answer.url.as_deref().unwrap_or_default();
    match write.result {
        Some(TicketWriteResult::Sent) => match write.kind {
            TicketWriteKind::Comment => {
                format!("crewdeck added the comment to {ticket} ({address}).")
            }
            TicketWriteKind::State => {
                format!("crewdeck changed the state of {ticket} to {detail} ({address}).")
            }
            TicketWriteKind::Create => {
                format!("crewdeck created {ticket}, \"{detail}\" ({address}).")
            }
        },
        Some(TicketWriteResult::Refused | TicketWriteResult::Failed) => {
            format!("crewdeck did not get this onto Azure DevOps: {detail}.")
        }
        None => LOOKS_AGAIN.to_owned(),
    }
}

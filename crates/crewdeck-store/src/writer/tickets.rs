use crewdeck_types::{
    Card, CardId, CardPurpose, CardShape, InboxMessageId, KEEP_FROM_TICKET_OPTION, ProjectId,
    TaskEventKind, TaskId, TicketSettings, TicketWriteId, TicketWriteKind, TicketWriteResult,
};
use rusqlite::{OptionalExtension, Transaction, params};

use super::{
    CardDraft, Writer, check_required, insert_assistant_action_in_tx, insert_card, moving,
    validate_card_shape,
};
use crate::queries::{self, CardOrigin};
use crate::tickets::{self, TaskTicket, TicketPlace, TicketWrite};
use crate::{AssistantAction, Error, Result};

const WRITE_IN_ACTION: &str = "write";
const NOT_BY_ITSELF: &str = "a comment goes by itself only to the task's own ticket, while the project sends comments by itself";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTicketWrite {
    pub id: TicketWriteId,
    pub task_id: TaskId,
    pub place: TicketPlace,
    pub kind: TicketWriteKind,
    pub ticket: Option<u64>,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketCard {
    pub title: String,
    pub body_html: String,
    pub shape: CardShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketStart {
    Send(TicketWrite),
    AlreadyTried(TicketWrite),
    Ended(TicketWrite),
}

pub(super) fn forget_project(tx: &Transaction<'_>, project_id: ProjectId) -> Result<()> {
    tx.execute(
        "DELETE FROM ticket_settings WHERE project_id = ?1",
        [project_id.to_string()],
    )?;
    Ok(())
}

pub(super) fn save_settings(tx: &Transaction<'_>, wanted: &TicketSettings) -> Result<()> {
    check_required("the Azure DevOps organization", &wanted.organization)?;
    check_required("the Azure DevOps project", &wanted.azure_project)?;
    tx.execute(
        "INSERT INTO ticket_settings
             (project_id, organization, azure_project, send_comments)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (project_id) DO UPDATE SET
             organization = excluded.organization,
             azure_project = excluded.azure_project,
             send_comments = excluded.send_comments",
        params![
            wanted.project_id.to_string(),
            wanted.organization,
            wanted.azure_project,
            wanted.send_comments
        ],
    )?;
    Ok(())
}

fn names_ticket(text: &str, ticket: u64) -> bool {
    let ticket = ticket.to_string();
    let is_open = |next: Option<char>| next.is_none_or(|ch| !ch.is_alphanumeric());
    text.match_indices(&ticket).any(|(start, found)| {
        is_open(text[..start].chars().next_back())
            && is_open(text[start + found.len()..].chars().next())
    })
}

fn source_of_link(
    tx: &Transaction<'_>,
    task_id: TaskId,
    answering: Option<InboxMessageId>,
    ticket: u64,
) -> Result<String> {
    let origin: Option<String> = tx.query_row(
        "SELECT origin_message_id FROM tasks WHERE id = ?1",
        [task_id.to_string()],
        |row| row.get(0),
    )?;
    let messages = [origin, answering.map(|id| id.to_string())];
    for message in messages.into_iter().flatten() {
        let text: Option<String> = tx
            .query_row(
                "SELECT json_extract(body, '$.text') FROM inbox_messages
                 WHERE id = ?1 AND recipient_kind = 'assistant'
                     AND json_extract(body, '$.type') IN ('userMessage', 'userText')",
                [&message],
                |row| row.get(0),
            )
            .optional()?;
        if text.is_some_and(|text| names_ticket(&text, ticket)) {
            return Ok(format!("message {message}"));
        }
    }
    Err(Error::Invalid(format!(
        "the user did not name ticket {ticket} in the message this task was made from, nor in the message you answer now, so it cannot become the task's own ticket; ask the user to write its number"
    )))
}

fn may_go_by_itself(tx: &Transaction<'_>, write: &TicketWrite) -> Result<bool> {
    let project_id = queries::require_task(tx, write.task_id)?.project_id;
    let is_on = tickets::settings(tx, project_id)?.is_some_and(|settings| {
        settings.send_comments
            && settings.organization == write.place.organization
            && settings.azure_project == write.place.azure_project
    });
    let own = tickets::own_ticket(tx, write.task_id)?;
    Ok(is_on
        && write.kind == TicketWriteKind::Comment
        && own.is_some_and(|own| own.place == write.place && Some(own.ticket) == write.ticket))
}

fn was_saved_for(
    tx: &Transaction<'_>,
    message_id: InboxMessageId,
    id: TicketWriteId,
) -> Result<bool> {
    let id = id.to_string();
    let actions = queries::assistant_actions(tx, message_id)?;
    Ok(actions.iter().any(|saved| {
        let write = saved.action.get(WRITE_IN_ACTION);
        write.and_then(serde_json::Value::as_str) == Some(id.as_str())
    }))
}

fn earlier_comment(
    tx: &Transaction<'_>,
    new: &NewTicketWrite,
    message_id: Option<InboxMessageId>,
) -> Result<Option<TicketWrite>> {
    for write in tickets::same_writes(tx, new.task_id, new.kind, &new.content)? {
        if write.ticket != new.ticket || write.place != new.place {
            continue;
        }
        let is_unsettled =
            write.result.is_none() && (write.tried_at_ms.is_some() || write.card_id.is_none());
        if is_unsettled
            || message_id
                .map(|message_id| was_saved_for(tx, message_id, write.id))
                .transpose()?
                .unwrap_or_default()
        {
            return Ok(Some(write));
        }
    }
    Ok(None)
}

fn is_open(card: &Card) -> bool {
    matches!(
        &card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: None,
            ..
        }
    )
}

fn was_allowed_on_card(tx: &Transaction<'_>, card_id: CardId) -> Result<bool> {
    let card = queries::card(tx, card_id)?;
    Ok(card.is_some_and(|card| {
        matches!(
            &card.shape,
            CardShape::Decision { answer: Some(answer), .. } if answer != KEEP_FROM_TICKET_OPTION
        )
    }))
}

fn insert(
    tx: &Transaction<'_>,
    new: &NewTicketWrite,
    card_id: Option<CardId>,
    now: i64,
) -> Result<TicketWrite> {
    check_required("the text for the ticket", &new.content)?;
    tx.execute(
        "INSERT INTO ticket_writes
             (id, task_id, organization, azure_project, kind, ticket, content, card_id,
              created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new.id.to_string(),
            new.task_id.to_string(),
            new.place.organization,
            new.place.azure_project,
            new.kind.as_str(),
            new.ticket.map(stored_number).transpose()?,
            new.content,
            card_id.map(|id| id.to_string()),
            now
        ],
    )?;
    require_write(tx, new.id)
}

fn stored_number(ticket: u64) -> Result<i64> {
    i64::try_from(ticket)
        .ok()
        .filter(|ticket| *ticket > 0)
        .ok_or_else(|| Error::Invalid(format!("{ticket} is not the number of a ticket")))
}

fn require_write(tx: &Transaction<'_>, id: TicketWriteId) -> Result<TicketWrite> {
    tickets::write(tx, id)?.ok_or_else(|| Error::NotFound {
        kind: "ticket write",
        id: id.to_string(),
    })
}

fn end(
    tx: &Transaction<'_>,
    write: &TicketWrite,
    ticket: Option<u64>,
    result: TicketWriteResult,
    note: String,
    now: i64,
) -> Result<TicketWrite> {
    let ticket = ticket.or(write.ticket);
    tx.execute(
        "UPDATE ticket_writes SET result = ?1, detail = ?2, ticket = ?3, ended_at_ms = ?4
         WHERE id = ?5",
        params![
            result.as_str(),
            note,
            ticket.map(stored_number).transpose()?,
            now,
            write.id.to_string()
        ],
    )?;
    queries::append_event(
        tx,
        write.task_id,
        now,
        TaskEventKind::TicketWriteEnded {
            write: write.kind,
            ticket,
            result,
            note,
        },
    )?;
    require_write(tx, write.id)
}

impl Writer {
    pub async fn set_ticket_settings(&self, wanted: TicketSettings) -> Result<TicketSettings> {
        self.write(move |tx, _now| {
            if queries::project(tx, wanted.project_id)?.is_none() {
                return Err(Error::NotFound {
                    kind: "project",
                    id: wanted.project_id.to_string(),
                });
            }
            save_settings(tx, &wanted)?;
            Ok(wanted)
        })
        .await
    }

    pub async fn remove_ticket_settings(&self, project_id: ProjectId) -> Result<()> {
        self.write(move |tx, _now| forget_project(tx, project_id))
            .await
    }

    pub async fn link_ticket(
        &self,
        task_id: TaskId,
        answering: Option<InboxMessageId>,
        wanted: TaskTicket,
        action: Option<AssistantAction>,
    ) -> Result<()> {
        self.write(move |tx, now| {
            queries::require_task(tx, task_id)?;
            let source = source_of_link(tx, task_id, answering, wanted.ticket)?;
            if tickets::own_ticket(tx, task_id)?.as_ref() != Some(&wanted) {
                tx.execute(
                    "INSERT INTO task_tickets
                         (task_id, organization, azure_project, ticket, source, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT (task_id) DO UPDATE SET
                         organization = excluded.organization,
                         azure_project = excluded.azure_project,
                         ticket = excluded.ticket,
                         source = excluded.source,
                         created_at_ms = excluded.created_at_ms",
                    params![
                        task_id.to_string(),
                        wanted.place.organization,
                        wanted.place.azure_project,
                        stored_number(wanted.ticket)?,
                        source,
                        now
                    ],
                )?;
                queries::append_event(
                    tx,
                    task_id,
                    now,
                    TaskEventKind::TicketLinked {
                        ticket: wanted.ticket,
                    },
                )?;
            }
            insert_assistant_action_in_tx(tx, action.as_ref(), task_id, now)
        })
        .await
    }

    pub async fn save_own_ticket_comment(
        &self,
        new: NewTicketWrite,
        mut action: Option<AssistantAction>,
    ) -> Result<TicketWrite> {
        self.write(move |tx, now| {
            moving::refuse_while_moving(tx, new.task_id)?;
            let message_id = action.as_ref().map(|action| action.message_id);
            let write = match earlier_comment(tx, &new, message_id)? {
                Some(earlier) => earlier,
                None => {
                    let write = insert(tx, &new, None, now)?;
                    if !may_go_by_itself(tx, &write)? {
                        return Err(Error::Invalid(NOT_BY_ITSELF.to_owned()));
                    }
                    write
                }
            };
            if let Some(fields) = action
                .as_mut()
                .and_then(|action| action.action.as_object_mut())
            {
                fields.insert(WRITE_IN_ACTION.to_owned(), write.id.to_string().into());
            }
            insert_assistant_action_in_tx(tx, action.as_ref(), new.task_id, now)?;
            Ok(write)
        })
        .await
    }

    pub async fn post_ticket_card(
        &self,
        new: NewTicketWrite,
        card: TicketCard,
        action: Option<AssistantAction>,
    ) -> Result<Card> {
        let (kind, options) = validate_card_shape(&card.shape)?;
        let cards_version = self.cards_version.clone();
        self.write_with_hook(
            move |tx, now| {
                let task_id = new.task_id;
                queries::require_task(tx, task_id)?;
                moving::refuse_while_moving(tx, task_id)?;
                for earlier in tickets::same_writes(tx, task_id, new.kind, &new.content)? {
                    if earlier.ticket == new.ticket
                        && earlier.place == new.place
                        && let Some(card_id) = earlier.card_id
                        && let Some(shown) = queries::card(tx, card_id)?
                        && is_open(&shown)
                    {
                        return Ok(shown);
                    }
                }
                let posted = insert_card(
                    tx,
                    CardDraft {
                        id: CardId::new(),
                        task_id,
                        title: card.title,
                        body_html: card.body_html,
                        shape: card.shape,
                        kind,
                        options,
                        posted_by: CardOrigin::Assistant,
                        purpose: CardPurpose::Decision,
                        remember_command: None,
                        resume_on_resolve: true,
                    },
                    now,
                )?;
                insert(tx, &new, Some(posted.id), now)?;
                insert_assistant_action_in_tx(tx, action.as_ref(), task_id, now)?;
                Ok(posted)
            },
            move |_| {
                cards_version.send_modify(|version| *version += 1);
            },
        )
        .await
    }

    pub async fn start_ticket_write(
        &self,
        id: TicketWriteId,
        chosen: Option<String>,
    ) -> Result<TicketStart> {
        self.write(move |tx, now| {
            let write = require_write(tx, id)?;
            if write.result.is_some() {
                return Ok(TicketStart::Ended(write));
            }
            if write.tried_at_ms.is_some() {
                return Ok(TicketStart::AlreadyTried(write));
            }
            moving::refuse_while_moving(tx, write.task_id)?;
            let allowed = match write.card_id {
                Some(card_id) => was_allowed_on_card(tx, card_id)?,
                None => may_go_by_itself(tx, &write)?,
            };
            if !allowed {
                let note = match write.card_id {
                    Some(_) => "the card was not answered with yes".to_owned(),
                    None => NOT_BY_ITSELF.to_owned(),
                };
                let refused = TicketWriteResult::Refused;
                return Ok(TicketStart::Ended(end(
                    tx, &write, None, refused, note, now,
                )?));
            }
            tx.execute(
                "UPDATE ticket_writes SET tried_at_ms = ?1, content = ifnull(?2, content)
                 WHERE id = ?3",
                params![now, chosen, id.to_string()],
            )?;
            Ok(TicketStart::Send(require_write(tx, id)?))
        })
        .await
    }

    pub async fn end_ticket_write(
        &self,
        id: TicketWriteId,
        ticket: Option<u64>,
        result: TicketWriteResult,
        note: String,
    ) -> Result<TicketWrite> {
        self.write(move |tx, now| {
            let write = require_write(tx, id)?;
            if write.result.is_some() {
                return Ok(write);
            }
            end(tx, &write, ticket, result, note, now)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::names_ticket;

    #[test]
    fn only_a_whole_number_names_a_ticket() {
        for text in [
            "fix 4312",
            "Fix #4312, please",
            "AB#4312: totals are wrong",
            "https://dev.azure.com/example/Shop/_workitems/edit/4312/",
        ] {
            assert!(names_ticket(text, 4312), "{text}");
        }
        for text in ["", "fix 43120", "fix 14312", "commit a4312f", "fix 431"] {
            assert!(!names_ticket(text, 4312), "{text}");
        }
    }
}

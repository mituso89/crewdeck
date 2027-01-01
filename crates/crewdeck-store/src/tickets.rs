use crewdeck_types::{
    Card, CardId, ProjectId, Snapshot, TaskId, TicketSettings, TicketWriteId, TicketWriteKind,
    TicketWriteResult,
};
use rusqlite::{Connection, Row};

use crate::queries::{collect, parse, parse_optional};
use crate::{Reader, Result};

const TICKET_CARD_FOR_AGENTS: &str =
    "This card is about an Azure DevOps ticket; use read_ticket to read the ticket.";
const SELECT_SETTINGS: &str = "SELECT ticket_settings.project_id, ticket_settings.organization,
    ticket_settings.azure_project, ticket_settings.send_comments FROM ticket_settings";
const SELECT_WRITE: &str = "SELECT id, task_id, organization, azure_project, kind, ticket, content,
    card_id, tried_at_ms, result, detail FROM ticket_writes";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketPlace {
    pub organization: String,
    pub azure_project: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTicket {
    pub place: TicketPlace,
    pub ticket: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketWrite {
    pub id: TicketWriteId,
    pub task_id: TaskId,
    pub place: TicketPlace,
    pub kind: TicketWriteKind,
    pub ticket: Option<u64>,
    pub content: String,
    pub card_id: Option<CardId>,
    pub tried_at_ms: Option<i64>,
    pub result: Option<TicketWriteResult>,
    pub detail: Option<String>,
}

fn number(row: &Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    let number: Option<i64> = row.get(index)?;
    number
        .map(|number| {
            u64::try_from(number)
                .map_err(|_error| rusqlite::Error::IntegralValueOutOfRange(index, number))
        })
        .transpose()
}

fn settings_row(row: &Row<'_>) -> rusqlite::Result<TicketSettings> {
    Ok(TicketSettings {
        project_id: parse(row, 0)?,
        organization: row.get(1)?,
        azure_project: row.get(2)?,
        send_comments: row.get(3)?,
    })
}

fn ticket_row(row: &Row<'_>) -> rusqlite::Result<TaskTicket> {
    Ok(TaskTicket {
        place: TicketPlace {
            organization: row.get(0)?,
            azure_project: row.get(1)?,
        },
        ticket: number(row, 2)?.unwrap_or_default(),
    })
}

fn write_row(row: &Row<'_>) -> rusqlite::Result<TicketWrite> {
    Ok(TicketWrite {
        id: parse(row, 0)?,
        task_id: parse(row, 1)?,
        place: TicketPlace {
            organization: row.get(2)?,
            azure_project: row.get(3)?,
        },
        kind: parse(row, 4)?,
        ticket: number(row, 5)?,
        content: row.get(6)?,
        card_id: parse_optional(row, 7)?,
        tried_at_ms: row.get(8)?,
        result: parse_optional(row, 9)?,
        detail: row.get(10)?,
    })
}

pub(crate) fn settings(conn: &Connection, project_id: ProjectId) -> Result<Option<TicketSettings>> {
    Ok(collect(
        conn,
        &format!("{SELECT_SETTINGS} WHERE project_id = ?1"),
        [project_id.to_string()],
        settings_row,
    )?
    .pop())
}

pub(crate) fn own_ticket(conn: &Connection, task_id: TaskId) -> Result<Option<TaskTicket>> {
    Ok(collect(
        conn,
        "SELECT organization, azure_project, ticket FROM task_tickets WHERE task_id = ?1",
        [task_id.to_string()],
        ticket_row,
    )?
    .pop())
}

pub(crate) fn write(conn: &Connection, id: TicketWriteId) -> Result<Option<TicketWrite>> {
    Ok(collect(
        conn,
        &format!("{SELECT_WRITE} WHERE id = ?1"),
        [id.to_string()],
        write_row,
    )?
    .pop())
}

pub(crate) fn same_writes(
    conn: &Connection,
    task_id: TaskId,
    kind: TicketWriteKind,
    content: &str,
) -> Result<Vec<TicketWrite>> {
    collect(
        conn,
        &format!(
            "{SELECT_WRITE} WHERE task_id = ?1 AND kind = ?2 AND content = ?3
             ORDER BY created_at_ms DESC, id DESC"
        ),
        [&task_id.to_string(), kind.as_str(), content],
        write_row,
    )
}

impl Reader {
    pub fn ticket_settings(&self) -> Result<Vec<TicketSettings>> {
        collect(
            &self.conn,
            &format!(
                "{SELECT_SETTINGS} JOIN projects ON projects.id = ticket_settings.project_id
                 WHERE projects.removed_at_ms IS NULL ORDER BY ticket_settings.project_id"
            ),
            [],
            settings_row,
        )
    }

    pub fn project_ticket_settings(&self, project_id: ProjectId) -> Result<Option<TicketSettings>> {
        settings(&self.conn, project_id)
    }

    pub fn task_ticket(&self, task_id: TaskId) -> Result<Option<TaskTicket>> {
        own_ticket(&self.conn, task_id)
    }

    pub fn ticket_write(&self, id: TicketWriteId) -> Result<Option<TicketWrite>> {
        write(&self.conn, id)
    }

    pub fn ticket_write_on_card(&self, card_id: CardId) -> Result<Option<TicketWrite>> {
        Ok(collect(
            &self.conn,
            &format!("{SELECT_WRITE} WHERE card_id = ?1"),
            [card_id.to_string()],
            write_row,
        )?
        .pop())
    }

    pub fn card_for_agents(&self, id: CardId) -> Result<Option<Card>> {
        self.card(id)?
            .map(|card| self.without_ticket_text(card))
            .transpose()
    }

    pub fn cards_for_agents(&self, task_id: TaskId) -> Result<Vec<Card>> {
        self.cards(task_id)?
            .into_iter()
            .map(|card| self.without_ticket_text(card))
            .collect()
    }

    pub fn snapshot_for_agents(&self) -> Result<Snapshot> {
        let mut snapshot = self.snapshot()?;
        snapshot.open_cards = snapshot
            .open_cards
            .into_iter()
            .map(|card| self.without_ticket_text(card))
            .collect::<Result<_>>()?;
        Ok(snapshot)
    }

    fn without_ticket_text(&self, mut card: Card) -> Result<Card> {
        if self.ticket_write_on_card(card.id)?.is_some() {
            TICKET_CARD_FOR_AGENTS.clone_into(&mut card.body_html);
        }
        Ok(card)
    }

    pub fn unsettled_ticket_writes(&self) -> Result<Vec<TicketWrite>> {
        collect(
            &self.conn,
            &format!(
                "{SELECT_WRITE} WHERE result IS NULL AND (tried_at_ms IS NOT NULL OR card_id IS NULL)
                 ORDER BY created_at_ms, id"
            ),
            [],
            write_row,
        )
    }
}

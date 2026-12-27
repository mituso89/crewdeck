use crewdeck_types::{CardId, Project, ProjectId, SharedCard, TaskEventKind};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::queries::{self, collect, parse};
use crate::{Error, Reader, Result, Writer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ShareError {
    #[error("only decision and note cards can be shared")]
    NotShareable,
    #[error(
        "sharing cards is off for this project; turn it on in Settings > Projects if its cards may leave this computer"
    )]
    SharingOff,
    #[error("this card is already shared; remove its link before you share it again")]
    AlreadyShared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredShare {
    pub shared: SharedCard,
    pub remote_id: Option<String>,
}

const SELECT: &str = "SELECT card_shares.card_id, cards.title, projects.name, card_shares.account, card_shares.url, card_shares.created_at_ms, card_shares.remote_id
     FROM card_shares
     JOIN cards ON cards.id = card_shares.card_id
     JOIN tasks ON tasks.id = cards.task_id
     JOIN projects ON projects.id = tasks.project_id";

fn share_row(row: &Row<'_>) -> rusqlite::Result<StoredShare> {
    Ok(StoredShare {
        shared: SharedCard {
            card_id: parse(row, 0)?,
            title: row.get(1)?,
            project_name: row.get(2)?,
            account: row.get(3)?,
            url: row.get(4)?,
            shared_at_ms: row.get(5)?,
        },
        remote_id: row.get(6)?,
    })
}

fn share(conn: &Connection, card_id: CardId) -> Result<Option<StoredShare>> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE card_shares.card_id = ?1"),
            [card_id.to_string()],
            share_row,
        )
        .optional()?)
}

fn require_share(conn: &Connection, card_id: CardId) -> Result<StoredShare> {
    share(conn, card_id)?.ok_or_else(|| Error::NotFound {
        kind: "shared card",
        id: card_id.to_string(),
    })
}

fn check_shareable(conn: &Connection, card_id: CardId) -> Result<()> {
    let card = queries::card(conn, card_id)?.ok_or_else(|| Error::NotFound {
        kind: "card",
        id: card_id.to_string(),
    })?;
    if !card.purpose.can_be_shared() {
        return Err(ShareError::NotShareable.into());
    }
    let project_id = queries::require_task(conn, card.task_id)?.project_id;
    if !queries::project(conn, project_id)?.is_some_and(|project| project.share_cards) {
        return Err(ShareError::SharingOff.into());
    }
    Ok(())
}

impl Reader {
    pub fn shared_cards(&self) -> Result<Vec<SharedCard>> {
        let shares = collect(
            &self.conn,
            &format!("{SELECT} ORDER BY card_shares.created_at_ms DESC, card_shares.card_id"),
            [],
            share_row,
        )?;
        Ok(shares.into_iter().map(|share| share.shared).collect())
    }

    pub fn card_share(&self, card_id: CardId) -> Result<Option<StoredShare>> {
        share(&self.conn, card_id)
    }

    pub fn check_shareable(&self, card_id: CardId) -> Result<()> {
        check_shareable(&self.conn, card_id)
    }
}

impl Writer {
    pub async fn set_project_share_cards(
        &self,
        project_id: ProjectId,
        on: bool,
    ) -> Result<Project> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE projects SET share_cards = ?1 WHERE id = ?2 AND removed_at_ms IS NULL",
                params![on, project_id.to_string()],
            )?;
            queries::project(tx, project_id)?.ok_or_else(|| Error::NotFound {
                kind: "project",
                id: project_id.to_string(),
            })
        })
        .await
    }

    pub async fn begin_card_share(&self, card_id: CardId, account: String) -> Result<()> {
        self.write(move |tx, now| {
            check_shareable(tx, card_id)?;
            let added = tx.execute(
                "INSERT INTO card_shares (card_id, account, created_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (card_id) DO NOTHING",
                params![card_id.to_string(), account, now],
            )?;
            if added == 0 {
                return Err(ShareError::AlreadyShared.into());
            }
            Ok(())
        })
        .await
    }

    pub async fn finish_card_share(
        &self,
        card_id: CardId,
        remote_id: String,
        url: String,
    ) -> Result<SharedCard> {
        self.write(move |tx, now| {
            tx.execute(
                "UPDATE card_shares SET remote_id = ?1, url = ?2 WHERE card_id = ?3",
                params![remote_id, url, card_id.to_string()],
            )?;
            let share = require_share(tx, card_id)?;
            append_card_event(tx, card_id, now, TaskEventKind::CardShared { card_id })?;
            Ok(share.shared)
        })
        .await
    }

    pub async fn forget_card_share(&self, card_id: CardId) -> Result<()> {
        self.write(move |tx, now| {
            let share = require_share(tx, card_id)?;
            tx.execute(
                "DELETE FROM card_shares WHERE card_id = ?1",
                [card_id.to_string()],
            )?;
            if share.remote_id.is_some() {
                append_card_event(tx, card_id, now, TaskEventKind::CardLinkRemoved { card_id })?;
            }
            Ok(())
        })
        .await
    }
}

fn append_card_event(
    conn: &Connection,
    card_id: CardId,
    now: i64,
    kind: TaskEventKind,
) -> Result<()> {
    let card = queries::card(conn, card_id)?.ok_or_else(|| Error::NotFound {
        kind: "card",
        id: card_id.to_string(),
    })?;
    queries::append_event(conn, card.task_id, now, kind)?;
    Ok(())
}

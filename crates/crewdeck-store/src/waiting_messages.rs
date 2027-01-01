use crewdeck_types::{ComputerId, ProjectId, RequestId, WaitingMessage};
use rusqlite::{Row, params};

use crate::attachments::check_message_files;
use crate::queries::{collect, parse};
use crate::{AttachmentFile, Error, Reader, Result, Writer};

fn waiting_row(row: &Row<'_>) -> rusqlite::Result<WaitingMessage> {
    Ok(WaitingMessage {
        id: parse(row, 0)?,
        computer_id: parse(row, 1)?,
        project_id: parse(row, 2)?,
        text: row.get(3)?,
        files: Vec::new(),
        problem: row.get(4)?,
        may_have_arrived: false,
        created_at_ms: row.get(5)?,
    })
}

impl Reader {
    pub fn waiting_messages(&self) -> Result<Vec<WaitingMessage>> {
        let mut messages = collect(
            &self.conn,
            "SELECT request_id, computer_id, project_id, text, problem, created_at_ms
             FROM waiting_messages ORDER BY seq",
            [],
            waiting_row,
        )?;
        for message in &mut messages {
            message.files = collect(
                &self.conn,
                "SELECT name FROM waiting_message_files WHERE request_id = ?1 ORDER BY position",
                [message.id.to_string()],
                |row| row.get(0),
            )?;
        }
        Ok(messages)
    }

    pub fn waiting_message_files(&self, id: RequestId) -> Result<Vec<AttachmentFile>> {
        collect(
            &self.conn,
            "SELECT name, content FROM waiting_message_files
             WHERE request_id = ?1 ORDER BY position",
            [id.to_string()],
            |row| {
                Ok(AttachmentFile {
                    name: row.get(0)?,
                    content: row.get(1)?,
                })
            },
        )
    }
}

impl Writer {
    pub async fn keep_waiting_message(
        &self,
        id: RequestId,
        computer_id: ComputerId,
        project_id: ProjectId,
        text: String,
        files: Vec<AttachmentFile>,
    ) -> Result<()> {
        if text.trim().is_empty() && files.is_empty() {
            return Err(Error::Invalid("user message must not be empty".to_owned()));
        }
        let files = tokio::task::spawn_blocking(move || check_message_files(files))
            .await
            .map_err(|error| {
                Error::Invalid(format!("the attachments could not be checked: {error}"))
            })??;
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO waiting_messages
                     (request_id, computer_id, project_id, text, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id.to_string(),
                    computer_id.to_string(),
                    project_id.to_string(),
                    text,
                    now
                ],
            )?;
            for (position, file) in (0_i64..).zip(&files) {
                tx.execute(
                    "INSERT INTO waiting_message_files (request_id, position, name, content)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![id.to_string(), position, file.name, file.content],
                )?;
            }
            Ok(())
        })
        .await
    }

    pub async fn stop_waiting_message(&self, id: RequestId, problem: String) -> Result<()> {
        self.write(move |tx, _now| {
            tx.execute(
                "UPDATE waiting_messages SET problem = ?2 WHERE request_id = ?1",
                params![id.to_string(), problem],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn remove_waiting_message(&self, id: RequestId) -> Result<bool> {
        self.write(move |tx, _now| {
            let removed = tx.execute(
                "DELETE FROM waiting_messages WHERE request_id = ?1",
                [id.to_string()],
            )?;
            Ok(removed > 0)
        })
        .await
    }
}

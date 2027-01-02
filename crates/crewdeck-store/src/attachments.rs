use std::collections::HashSet;
use std::io::Write;

use crewdeck_types::{
    AgentKind, AgentSessionId, Attachment, AttachmentId, AttachmentType, InboxMessage,
    InboxMessageBody, InboxMessageId, InboxRecipient, MAX_ATTACHMENTS, MESSAGE_MAX_BYTES,
    MESSAGE_TEXT_MAX_BYTES, PICTURE_MAX_BYTES, ProjectId, TASK_MAX_BYTES, TEXT_MAX_BYTES, TaskId,
    attachment_name, attachment_size, picture_refusal,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::picture::is_damaged;
use crate::queries::{self, collect, parse};
use crate::{Error, Reader, Result, Writer};

pub const CONTENT_KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1_000;
const UNPLACED_LISTED: i64 = 16;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachmentError {
    #[error("a message can have at most {MAX_ATTACHMENTS} attachments; this one has {0}")]
    TooMany(usize),
    #[error("\"{0}\" is empty")]
    Empty(String),
    #[error(
        "\"{0}\" is not a PNG, JPEG, GIF or WebP picture and not a plain text file (UTF-8), so crewdeck cannot attach it"
    )]
    UnknownType(String),
    #[error(
        "\"{0}\" is a damaged picture: its content cannot be read as a picture, so crewdeck cannot attach it"
    )]
    Damaged(String),
    #[error("\"{name}\" is {}, and {kind} can be at most {}", attachment_size(*size), attachment_size(*limit))]
    TooLarge {
        name: String,
        kind: &'static str,
        size: usize,
        limit: usize,
    },
    #[error("the attachments are {} together, and a message can have at most {}", attachment_size(*.0), attachment_size(MESSAGE_MAX_BYTES))]
    MessageTooLarge(usize),
    #[error("the text files are {} together, and a message can have at most {} of text files", attachment_size(*.0), attachment_size(MESSAGE_TEXT_MAX_BYTES))]
    MessageTextTooLarge(usize),
    #[error(
        "nothing was sent or changed: the files of this task would be {} together, and crewdeck keeps at most {} for one task. Leave out files the task does not need, or create a new task for them",
        attachment_size(*.0),
        attachment_size(TASK_MAX_BYTES)
    )]
    TaskTooLarge(usize),
    #[error("{0}")]
    PictureRefused(String),
    #[error(
        "\"{0}\" is no longer stored; crewdeck removes attachments 30 days after they were sent. Ask the user to attach it again"
    )]
    Removed(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct AttachmentFile {
    pub name: String,
    pub content: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageContent {
    pub text: String,
    pub attachments: Vec<AttachmentId>,
}

impl From<String> for MessageContent {
    fn from(text: String) -> Self {
        Self {
            text,
            attachments: Vec::new(),
        }
    }
}

impl From<&str> for MessageContent {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

pub(crate) struct CheckedFile {
    pub(crate) name: String,
    media_type: AttachmentType,
    pub(crate) content: Vec<u8>,
}

pub fn check_attachment(name: &str, content: &[u8]) -> Result<AttachmentType, AttachmentError> {
    let name = attachment_name(name);
    let size = content.len();
    if size == 0 {
        return Err(AttachmentError::Empty(name));
    }
    let Some(media_type) = AttachmentType::detect(content) else {
        return Err(AttachmentError::UnknownType(name));
    };
    let (kind, limit) = if media_type.is_picture() {
        ("a picture", PICTURE_MAX_BYTES)
    } else {
        ("a text file", TEXT_MAX_BYTES)
    };
    if size > limit {
        return Err(AttachmentError::TooLarge {
            name,
            kind,
            size,
            limit,
        });
    }
    if is_damaged(media_type, content) {
        return Err(AttachmentError::Damaged(name));
    }
    Ok(media_type)
}

fn check(file: AttachmentFile) -> Result<CheckedFile, AttachmentError> {
    Ok(CheckedFile {
        media_type: check_attachment(&file.name, &file.content)?,
        name: attachment_name(&file.name),
        content: file.content,
    })
}

pub(crate) fn check_message_files(
    files: Vec<AttachmentFile>,
) -> Result<Vec<CheckedFile>, AttachmentError> {
    if files.len() > MAX_ATTACHMENTS {
        return Err(AttachmentError::TooMany(files.len()));
    }
    let checked = files
        .into_iter()
        .map(check)
        .collect::<Result<Vec<_>, _>>()?;
    let text = checked
        .iter()
        .filter(|file| !file.media_type.is_picture())
        .map(|file| file.content.len())
        .sum::<usize>();
    if text > MESSAGE_TEXT_MAX_BYTES {
        return Err(AttachmentError::MessageTextTooLarge(text));
    }
    let total = checked.iter().map(|file| file.content.len()).sum::<usize>();
    if total > MESSAGE_MAX_BYTES {
        return Err(AttachmentError::MessageTooLarge(total));
    }
    Ok(checked)
}

const COLUMNS: &str =
    "attachments.id, attachments.name, attachments.media_type, attachments.size_bytes";

fn attachment_row(row: &Row<'_>) -> rusqlite::Result<Attachment> {
    Ok(Attachment {
        id: parse(row, 0)?,
        name: row.get(1)?,
        media_type: parse(row, 2)?,
        size_bytes: row.get(3)?,
    })
}

pub(crate) fn of_message(conn: &Connection, message_id: InboxMessageId) -> Result<Vec<Attachment>> {
    collect(
        conn,
        &format!("SELECT {COLUMNS} FROM attachments WHERE message_id = ?1 ORDER BY position"),
        [message_id.to_string()],
        attachment_row,
    )
}

pub(crate) fn of_task(conn: &Connection, task_id: TaskId) -> Result<Vec<Attachment>> {
    collect(
        conn,
        &format!(
            "SELECT {COLUMNS} FROM task_attachments
             JOIN attachments ON attachments.id = task_attachments.attachment_id
             WHERE task_attachments.task_id = ?1
             ORDER BY attachments.created_at_ms, attachments.message_id, attachments.position"
        ),
        [task_id.to_string()],
        attachment_row,
    )
}

fn sent_to(conn: &Connection, sessions: &str, id: String) -> Result<HashSet<AttachmentId>> {
    let sent = collect(
        conn,
        &format!(
            "SELECT DISTINCT json_extract(attached.value, '$.id')
             FROM inbox_messages, json_each(inbox_messages.body, '$.attachments') AS attached
             WHERE inbox_messages.recipient_session_id IN ({sessions})"
        ),
        [id],
        |row| parse(row, 0),
    )?;
    Ok(sent.into_iter().collect())
}

pub(crate) fn sent_of_task(conn: &Connection, task_id: TaskId) -> Result<Vec<AttachmentId>> {
    let sent = sent_to(
        conn,
        "SELECT id FROM agent_sessions WHERE task_id = ?1 AND role = 'builder'",
        task_id.to_string(),
    )?;
    Ok(of_task(conn, task_id)?
        .into_iter()
        .map(|attachment| attachment.id)
        .filter(|id| sent.contains(id))
        .collect())
}

fn task_is_older(conn: &Connection, task_id: TaskId, message_id: InboxMessageId) -> Result<bool> {
    let task = queries::require_task(conn, task_id)?;
    let message = queries::require_inbox_message(conn, message_id)?;
    let origin = conn.query_row(
        "SELECT inbox_messages.seq FROM tasks
         LEFT JOIN inbox_messages ON inbox_messages.id = tasks.origin_message_id
         WHERE tasks.id = ?1",
        [task_id.to_string()],
        |row| row.get::<_, Option<i64>>(0),
    )?;
    Ok(
        origin.map_or(task.created_at_ms < message.created_at_ms, |seq| {
            seq < message.seq
        }),
    )
}

fn unplaced(conn: &Connection, project_id: ProjectId, before_seq: i64) -> Result<Vec<Attachment>> {
    let mut found = collect(
        conn,
        &format!(
            "SELECT {COLUMNS} FROM attachments
             JOIN inbox_messages ON inbox_messages.id = attachments.message_id
             WHERE attachments.content_removed_at_ms IS NULL
               AND json_extract(inbox_messages.body, '$.projectId') = ?1
               AND inbox_messages.seq < ?2
               AND NOT EXISTS (SELECT 1 FROM task_attachments WHERE attachment_id = attachments.id)
             ORDER BY inbox_messages.seq DESC, attachments.position DESC LIMIT ?3"
        ),
        params![project_id.to_string(), before_seq, UNPLACED_LISTED],
        attachment_row,
    )?;
    found.reverse();
    Ok(found)
}

fn require(conn: &Connection, id: AttachmentId) -> Result<Attachment> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM attachments WHERE id = ?1"),
        [id.to_string()],
        attachment_row,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound {
        kind: "attachment",
        id: id.to_string(),
    })
}

fn require_stored(conn: &Connection, id: AttachmentId) -> Result<Attachment> {
    let attachment = require(conn, id)?;
    let removed = conn.query_row(
        "SELECT content_removed_at_ms IS NOT NULL FROM attachments WHERE id = ?1",
        [id.to_string()],
        |row| row.get::<_, bool>(0),
    )?;
    if removed {
        return Err(AttachmentError::Removed(attachment.name).into());
    }
    Ok(attachment)
}

fn picture_support(conn: &Connection, agent: AgentKind) -> Result<Option<bool>> {
    Ok(conn
        .query_row(
            "SELECT accepts FROM agent_picture_support WHERE agent = ?1",
            [agent.as_str()],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn resolve(conn: &Connection, ids: &[AttachmentId]) -> Result<Vec<Attachment>> {
    let mut seen = HashSet::new();
    ids.iter()
        .filter(|id| seen.insert(**id))
        .map(|id| require(conn, *id))
        .collect()
}

pub(crate) fn link_to_task(
    conn: &Connection,
    task_id: TaskId,
    attachments: &[Attachment],
) -> Result<()> {
    for attachment in attachments {
        conn.execute(
            "INSERT OR IGNORE INTO task_attachments (task_id, attachment_id) VALUES (?1, ?2)",
            params![task_id.to_string(), attachment.id.to_string()],
        )?;
    }
    Ok(())
}

fn kept_size(conn: &Connection, task_id: TaskId) -> Result<usize> {
    let size = conn.query_row(
        "SELECT COALESCE(SUM(attachments.size_bytes), 0) FROM task_attachments
         JOIN attachments ON attachments.id = task_attachments.attachment_id
         WHERE task_attachments.task_id = ?1 AND attachments.content_removed_at_ms IS NULL",
        [task_id.to_string()],
        |row| row.get::<_, i64>(0),
    )?;
    usize::try_from(size).map_err(|error| Error::Invalid(error.to_string()))
}

fn check_room(conn: &Connection, task_id: TaskId, attachments: &[Attachment]) -> Result<()> {
    let own = of_task(conn, task_id)?;
    let added = attachments
        .iter()
        .filter(|attachment| !own.contains(attachment))
        .map(|attachment| usize::try_from(attachment.size_bytes).unwrap_or_default())
        .sum::<usize>();
    let total = kept_size(conn, task_id)? + added;
    if added > 0 && total > TASK_MAX_BYTES {
        return Err(AttachmentError::TaskTooLarge(total).into());
    }
    Ok(())
}

pub(crate) fn room_for_start_texts(
    conn: &Connection,
    task_id: TaskId,
    chosen: &[AttachmentId],
) -> Result<usize> {
    let chosen = resolve(conn, chosen)?;
    let own = of_task(conn, task_id)?;
    let size = |attachment: &Attachment| usize::try_from(attachment.size_bytes).unwrap_or_default();
    let texts = chosen
        .iter()
        .filter(|attachment| !attachment.media_type.is_picture())
        .map(size)
        .sum::<usize>();
    let added = chosen
        .iter()
        .filter(|attachment| !own.contains(attachment))
        .map(size)
        .sum::<usize>();
    let in_message = MESSAGE_TEXT_MAX_BYTES.saturating_sub(texts);
    let in_task = TASK_MAX_BYTES.saturating_sub(kept_size(conn, task_id)? + added);
    Ok(in_message.min(in_task))
}

pub(crate) fn add_to_task(
    conn: &Connection,
    task_id: TaskId,
    attachments: &[Attachment],
) -> Result<()> {
    check_room(conn, task_id, attachments)?;
    link_to_task(conn, task_id, attachments)
}

pub(crate) fn log_failed_clean_up(cleaned: Result<()>) {
    if let Err(error) = cleaned {
        let _ = writeln!(
            std::io::stderr(),
            "crewdeck: old attachments could not be removed; crewdeck tries again later: {error}"
        );
    }
}

pub(crate) fn remove_old_content(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE attachments SET content = NULL, content_removed_at_ms = ?1
         WHERE content_removed_at_ms IS NULL
           AND created_at_ms <= ?2
           AND NOT EXISTS (
               SELECT 1 FROM inbox_messages
               WHERE inbox_messages.id = attachments.message_id
                 AND inbox_messages.acknowledged_at_ms IS NULL)
           AND NOT EXISTS (
               SELECT 1 FROM task_attachments
               JOIN tasks ON tasks.id = task_attachments.task_id
               WHERE task_attachments.attachment_id = attachments.id
                 AND tasks.state IN ('queued', 'running', 'waiting'))",
        params![now, now.saturating_sub(CONTENT_KEPT_MS)],
    )?;
    Ok(())
}

pub(crate) fn describe(files: &[CheckedFile]) -> Result<Vec<Attachment>> {
    files
        .iter()
        .map(|file| {
            Ok(Attachment {
                id: AttachmentId::new(),
                name: file.name.clone(),
                media_type: file.media_type,
                size_bytes: i64::try_from(file.content.len())
                    .map_err(|error| Error::Invalid(error.to_string()))?,
            })
        })
        .collect()
}

pub(crate) fn insert_files(
    conn: &Connection,
    message_id: InboxMessageId,
    attachments: &[Attachment],
    files: &[CheckedFile],
    now: i64,
) -> Result<()> {
    for (position, (attachment, file)) in attachments.iter().zip(files).enumerate() {
        conn.execute(
            "INSERT INTO attachments (id, message_id, position, name, media_type, size_bytes, created_at_ms, content)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                attachment.id.to_string(),
                message_id.to_string(),
                i64::try_from(position).map_err(|error| Error::Invalid(error.to_string()))?,
                attachment.name,
                attachment.media_type.as_str(),
                attachment.size_bytes,
                now,
                file.content
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn check_task_files(
    files: Vec<AttachmentFile>,
) -> Result<Vec<CheckedFile>, AttachmentError> {
    let files = files
        .into_iter()
        .map(check)
        .collect::<Result<Vec<_>, _>>()?;
    let total = files.iter().map(|file| file.content.len()).sum::<usize>();
    if total > TASK_MAX_BYTES {
        return Err(AttachmentError::TaskTooLarge(total));
    }
    Ok(files)
}

pub(crate) fn store_moved(
    conn: &Connection,
    task_id: TaskId,
    message_id: InboxMessageId,
    files: &[CheckedFile],
    now: i64,
) -> Result<()> {
    let attachments = describe(files)?;
    insert_files(conn, message_id, &attachments, files, now)?;
    link_to_task(conn, task_id, &attachments)
}

fn post(
    conn: &Connection,
    project_id: ProjectId,
    text: String,
    files: &[CheckedFile],
    now: i64,
) -> Result<InboxMessage> {
    let project = queries::project(conn, project_id)?.ok_or_else(|| Error::NotFound {
        kind: "project",
        id: project_id.to_string(),
    })?;
    if files.iter().any(|file| file.media_type.is_picture()) {
        let (agent, location) = project.next_builder(&[], None);
        if let Some(reason) = picture_refusal(agent, location, picture_support(conn, agent)?) {
            return Err(AttachmentError::PictureRefused(reason).into());
        }
    }
    let attachments = describe(files)?;
    let message = queries::insert_inbox_message(
        conn,
        &InboxRecipient::Assistant,
        InboxMessageBody::UserMessage {
            project_id,
            text,
            attachments: attachments.clone(),
        },
        now,
    )?;
    insert_files(conn, message.id, &attachments, files, now)?;
    Ok(message)
}

impl Reader {
    pub fn attachments(&self, ids: &[AttachmentId]) -> Result<Vec<Attachment>> {
        resolve(&self.conn, ids)
    }

    pub fn attachment_content(&self, id: AttachmentId) -> Result<Option<Vec<u8>>> {
        self.conn
            .query_row(
                "SELECT content FROM attachments WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound {
                kind: "attachment",
                id: id.to_string(),
            })
    }

    pub fn message_attachments(&self, message_id: InboxMessageId) -> Result<Vec<Attachment>> {
        of_message(&self.conn, message_id)
    }

    pub fn task_attachments(&self, task_id: TaskId) -> Result<Vec<Attachment>> {
        of_task(&self.conn, task_id)
    }

    pub fn sent_task_attachments(&self, task_id: TaskId) -> Result<Vec<AttachmentId>> {
        sent_of_task(&self.conn, task_id)
    }

    pub fn sent_session_attachments(
        &self,
        session_id: AgentSessionId,
    ) -> Result<HashSet<AttachmentId>> {
        sent_to(&self.conn, "?1", session_id.to_string())
    }

    pub fn task_is_older(&self, task_id: TaskId, message_id: InboxMessageId) -> Result<bool> {
        task_is_older(&self.conn, task_id, message_id)
    }

    pub fn unplaced_attachments(
        &self,
        project_id: ProjectId,
        before_seq: i64,
    ) -> Result<Vec<Attachment>> {
        unplaced(&self.conn, project_id, before_seq)
    }

    pub fn stored_attachments(&self, ids: &[AttachmentId]) -> Result<Vec<Attachment>> {
        ids.iter()
            .map(|id| require_stored(&self.conn, *id))
            .collect()
    }

    pub fn check_task_room(&self, task_id: TaskId, ids: &[AttachmentId]) -> Result<()> {
        check_room(&self.conn, task_id, &resolve(&self.conn, ids)?)
    }

    pub fn picture_support(&self, agent: AgentKind) -> Result<Option<bool>> {
        picture_support(&self.conn, agent)
    }
}

impl Writer {
    pub async fn post_user_message_with_files(
        &self,
        project_id: ProjectId,
        text: String,
        files: Vec<AttachmentFile>,
    ) -> Result<InboxMessage> {
        if text.trim().is_empty() && files.is_empty() {
            return Err(Error::Invalid("user message must not be empty".to_owned()));
        }
        let files = tokio::task::spawn_blocking(move || check_message_files(files))
            .await
            .map_err(|error| {
                Error::Invalid(format!("the attachments could not be checked: {error}"))
            })??;
        let message = self
            .write_to_inbox(move |tx, now| post(tx, project_id, text, &files, now))
            .await?;
        log_failed_clean_up(self.write(|tx, now| remove_old_content(tx, now)).await);
        Ok(message)
    }

    pub async fn record_picture_support(&self, agent: AgentKind, accepts: bool) -> Result<()> {
        self.write(move |tx, now| {
            tx.execute(
                "INSERT INTO agent_picture_support (agent, accepts, checked_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (agent) DO UPDATE SET accepts = ?2, checked_at_ms = ?3",
                params![agent.as_str(), accepts, now],
            )?;
            Ok(())
        })
        .await
    }
}

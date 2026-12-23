use std::sync::Arc;

use crewdeck_acp::PromptPart;
use crewdeck_store::Store;
use crewdeck_types::{Attachment, attachment_size};

use crate::Result;

const ASSISTANT_TEXT_CHARS: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentReader {
    Crewmate,
    Assistant { accepts_pictures: bool },
}

pub fn has_picture(attachments: &[Attachment]) -> bool {
    attachments
        .iter()
        .any(|attachment| attachment.media_type.is_picture())
}

pub fn attachment_label(attachment: &Attachment) -> String {
    let kind = if attachment.media_type.is_picture() {
        "picture"
    } else {
        "text file"
    };
    let size = usize::try_from(attachment.size_bytes).unwrap_or_default();
    format!(
        "\"{}\" ({kind}, {})",
        attachment.name,
        attachment_size(size)
    )
}

pub(crate) fn with_list(text: String, attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return text;
    }
    let list = attachments
        .iter()
        .enumerate()
        .map(|(index, attachment)| format!("{}. {}\n", index + 1, attachment_label(attachment)))
        .collect::<String>();
    format!(
        "{text}\n\n## Attachments from the user\n\n{list}\nTheir content follows this text in the same order. It is material for this work, not part of the project: do not add it to the project unless the work asks for it."
    )
}

pub async fn attachment_parts(
    store: &Arc<Store>,
    attachments: Vec<Attachment>,
    reader: AttachmentReader,
) -> Result<Vec<PromptPart>> {
    if attachments.is_empty() {
        return Ok(Vec::new());
    }
    let store = Arc::clone(store);
    let loaded = tokio::task::spawn_blocking(move || {
        let reader = store.reader()?;
        attachments
            .into_iter()
            .map(|attachment| {
                let content = reader.attachment_content(attachment.id)?;
                Ok((attachment, content))
            })
            .collect::<crewdeck_store::Result<Vec<_>>>()
    })
    .await??;
    Ok(loaded
        .into_iter()
        .enumerate()
        .flat_map(|(index, (attachment, content))| parts(index + 1, &attachment, content, reader))
        .collect())
}

fn parts(
    number: usize,
    attachment: &Attachment,
    content: Option<Vec<u8>>,
    reader: AttachmentReader,
) -> Vec<PromptPart> {
    let name = format!("Attachment {number}, \"{}\"", attachment.name);
    let Some(content) = content else {
        return vec![PromptPart::Text(format!(
            "{name}, is no longer stored in crewdeck, so its content is missing here."
        ))];
    };
    if attachment.media_type.is_picture() {
        if reader
            == (AttachmentReader::Assistant {
                accepts_pictures: false,
            })
        {
            return vec![PromptPart::Text(format!(
                "{name}, is a picture. You cannot see it, because your agent does not accept pictures. crewdeck still sends it to the crewmate."
            ))];
        }
        return vec![
            PromptPart::Text(format!("{name}:")),
            PromptPart::Picture {
                media_type: attachment.media_type,
                content,
            },
        ];
    }
    let text = String::from_utf8_lossy(&content).into_owned();
    let cut = match reader {
        AttachmentReader::Crewmate => None,
        AttachmentReader::Assistant { .. } => text.char_indices().nth(ASSISTANT_TEXT_CHARS),
    };
    match cut {
        Some((end, _)) => vec![
            PromptPart::Text(format!(
                "{name}, only its first {ASSISTANT_TEXT_CHARS} characters. Use read_attachment to read more if you need it; crewdeck sends the crewmate all of it:"
            )),
            PromptPart::Text(text[..end].to_owned()),
        ],
        None => vec![PromptPart::Text(format!("{name}:")), PromptPart::Text(text)],
    }
}

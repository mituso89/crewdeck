use std::fmt;
use std::str::FromStr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{AgentKind, AttachmentId, UnknownVariant, WorkerLocation};

pub const MAX_ATTACHMENTS: usize = 8;
pub const PICTURE_MAX_BYTES: usize = 3_500_000;
pub const TEXT_MAX_BYTES: usize = 200_000;
pub const MESSAGE_MAX_BYTES: usize = 10_000_000;
pub const MESSAGE_TEXT_MAX_BYTES: usize = 400_000;
pub const TASK_MAX_BYTES: usize = 50_000_000;
const NAME_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: AttachmentId,
    pub name: String,
    pub media_type: AttachmentType,
    pub size_bytes: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum AttachmentType {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
    #[serde(rename = "text/plain")]
    Text,
}

impl AttachmentType {
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::Gif, Self::Webp, Self::Text];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Text => "text/plain",
        }
    }

    #[must_use]
    pub fn is_picture(self) -> bool {
        self != Self::Text
    }

    #[must_use]
    pub fn detect(content: &[u8]) -> Option<Self> {
        if content.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if content.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if is_plain_text(content) {
            Some(Self::Text)
        } else if content.starts_with(b"GIF87a") || content.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if content.starts_with(b"RIFF") && content.get(8..12) == Some(b"WEBP") {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

impl fmt::Display for AttachmentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AttachmentType {
    type Err = UnknownVariant;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| UnknownVariant(s.to_owned()))
    }
}

fn is_plain_text(content: &[u8]) -> bool {
    std::str::from_utf8(content).is_ok_and(|text| {
        !text.chars().any(|ch| {
            ch.is_control() && !matches!(ch, '\u{7}'..='\r' | '\u{1b}' | '\u{80}'..='\u{9f}')
        })
    })
}

#[must_use]
pub fn attachment_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned = last
        .chars()
        .map(|ch| if ch.is_whitespace() { ' ' } else { ch })
        .filter(|ch| !ch.is_control() && !is_direction_mark(*ch))
        .collect::<String>();
    let name = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(NAME_MAX_CHARS)
        .collect::<String>();
    if name.is_empty() {
        "Attachment".to_owned()
    } else {
        name
    }
}

fn is_direction_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'
    )
}

#[must_use]
pub fn attachment_size(bytes: usize) -> String {
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{} KB", bytes.div_ceil(1_000))
    } else {
        let tenths = bytes.div_ceil(100_000);
        format!("{}.{} MB", tenths / 10, tenths % 10)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NewAttachment {
    pub name: String,
    pub base64: String,
}

impl fmt::Debug for NewAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewAttachment")
            .field("base64_bytes", &self.base64.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentContent {
    pub attachment: Attachment,
    pub base64: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardPicture {
    pub base64: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum FileDrag {
    Over,
    Left,
    Dropped,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DroppedFiles {
    pub files: Vec<NewAttachment>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PictureSupport {
    Accepted,
    Refused { reason: String },
    Unknown { reason: String },
}

#[must_use]
pub fn picture_refusal(
    agent: AgentKind,
    location: WorkerLocation,
    accepts_images: Option<bool>,
) -> Option<String> {
    if location == WorkerLocation::Cloud {
        return Some(
            "Devin cloud workers cannot get pictures from crewdeck. Describe the picture in words, or let this project's workers run on this computer in Settings > Projects."
                .to_owned(),
        );
    }
    (accepts_images == Some(false)).then(|| {
        format!(
            "The {} agent says it does not accept pictures. Describe the picture in words, or choose another crew agent for this project in Settings > Projects.",
            agent.title()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_type_comes_from_the_content() {
        let webp = b"RIFF\x10\0\0\0WEBPVP8 ";
        for (content, found) in [
            (
                b"\x89PNG\r\n\x1a\n\0\0".as_slice(),
                Some(AttachmentType::Png),
            ),
            (b"\xff\xd8\xff\xe0", Some(AttachmentType::Jpeg)),
            (b"GIF89a\x01\0\x01\0", Some(AttachmentType::Gif)),
            (b"GIF89a is a format", Some(AttachmentType::Text)),
            (b"RIFFlog WEBP notes", Some(AttachmentType::Text)),
            (webp, Some(AttachmentType::Webp)),
            (b"RIFF\x10\0\0\0WAVE", None),
            ("caf\u{e9}\n\tok".as_bytes(), Some(AttachmentType::Text)),
            (b"<svg onload=\"x\"/>", Some(AttachmentType::Text)),
            (b"a\0b", None),
            (b"\xff\xfeh\0i\0", None),
            (b"%PDF-1.7\n\xe2\xe3", None),
        ] {
            assert_eq!(AttachmentType::detect(content), found, "{content:?}");
        }
    }

    #[test]
    fn a_name_keeps_no_path_control_or_direction_marks() {
        for (name, cleaned) in [
            ("shot.png", "shot.png"),
            ("../../etc/passwd", "passwd"),
            ("C:\\Users\\me\\notes.txt", "notes.txt"),
            ("a\nb\u{202e}gnp.txt", "a bgnp.txt"),
            ("folder/", "Attachment"),
            ("  ", "Attachment"),
        ] {
            assert_eq!(attachment_name(name), cleaned);
        }
        assert_eq!(attachment_name(&"x".repeat(500)).chars().count(), 120);
    }

    #[test]
    fn sizes_round_up_to_a_short_label() {
        for (bytes, label) in [
            (12, "12 B"),
            (1_001, "2 KB"),
            (3_500_000, "3.5 MB"),
            (3_500_001, "3.6 MB"),
        ] {
            assert_eq!(attachment_size(bytes), label);
        }
    }

    #[test]
    fn a_picture_is_refused_for_the_cloud_and_for_an_agent_that_says_no() {
        let local = WorkerLocation::Local;
        assert_eq!(picture_refusal(AgentKind::Claude, local, Some(true)), None);
        assert_eq!(picture_refusal(AgentKind::Claude, local, None), None);
        assert!(
            picture_refusal(AgentKind::Codex, local, Some(false))
                .is_some_and(|reason| reason.contains("Codex"))
        );
        assert!(picture_refusal(AgentKind::Devin, WorkerLocation::Cloud, Some(true)).is_some());
    }

    #[test]
    fn debug_output_never_holds_content() {
        let attachment = NewAttachment {
            name: "secret.txt".to_owned(),
            base64: "c2VjcmV0".to_owned(),
        };
        let shown = format!("{attachment:?}");
        assert!(!shown.contains("c2VjcmV0") && !shown.contains("secret.txt"));
    }
}

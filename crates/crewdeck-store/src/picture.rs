use std::io::Cursor;

use crewdeck_types::AttachmentType;
use image::{ImageError, ImageFormat, ImageReader, Limits};

const DECODE_MAX_BYTES: u64 = 256 * 1024 * 1024;
const JPEG_START_BYTES: usize = 2;
const JPEG_MARKER: u8 = 0xff;
const JPEG_END: u8 = 0xd9;

fn format(media_type: AttachmentType) -> Option<ImageFormat> {
    match media_type {
        AttachmentType::Png => Some(ImageFormat::Png),
        AttachmentType::Jpeg => Some(ImageFormat::Jpeg),
        AttachmentType::Gif => Some(ImageFormat::Gif),
        AttachmentType::Webp => Some(ImageFormat::WebP),
        AttachmentType::Text => None,
    }
}

fn jpeg_reaches_its_end(content: &[u8]) -> bool {
    let mut at = JPEG_START_BYTES;
    while let Some(found) = content
        .get(at..)
        .and_then(|rest| rest.iter().position(|byte| *byte == JPEG_MARKER))
    {
        at += found + 1;
        match content.get(at) {
            Some(&JPEG_END) => return true,
            Some(&JPEG_MARKER) => {}
            Some(0 | 0x01 | 0xd0..=0xd8) => at += 1,
            Some(_) => {
                let Some(length) = content.get(at + 1..at + 3) else {
                    return false;
                };
                at += 1 + usize::from(u16::from_be_bytes([length[0], length[1]]));
            }
            None => return false,
        }
    }
    false
}

pub(crate) fn is_damaged(media_type: AttachmentType, content: &[u8]) -> bool {
    let Some(format) = format(media_type) else {
        return false;
    };
    if format == ImageFormat::Jpeg && !jpeg_reaches_its_end(content) {
        return true;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(DECODE_MAX_BYTES);
    let mut reader = ImageReader::with_format(Cursor::new(content), format);
    reader.limits(limits);
    matches!(
        reader.decode(),
        Err(ImageError::Decoding(_) | ImageError::IoError(_))
    )
}

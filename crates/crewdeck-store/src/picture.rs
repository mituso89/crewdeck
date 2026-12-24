use std::io::Cursor;

use crewdeck_types::AttachmentType;
use image::{ImageError, ImageFormat, ImageReader, Limits};

const DECODE_MAX_BYTES: u64 = 256 * 1024 * 1024;
const JPEG_START_BYTES: usize = 2;
const JPEG_MARKER: u8 = 0xff;
const JPEG_END: u8 = 0xd9;
const PNG_START_BYTES: usize = 8;
const GIF_START_BYTES: usize = 13;
const RIFF_HEADER_BYTES: usize = 8;
const WEBP_START_BYTES: usize = 12;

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

fn four_bytes(content: &[u8], at: usize) -> Option<[u8; 4]> {
    content.get(at..)?.first_chunk().copied()
}

fn png_end(content: &[u8]) -> Option<usize> {
    let mut at = PNG_START_BYTES;
    loop {
        let length = usize::try_from(u32::from_be_bytes(four_bytes(content, at)?)).ok()?;
        let kind = four_bytes(content, at + 4)?;
        at = at.checked_add(length)?.checked_add(12)?;
        if kind == *b"IEND" {
            return (at <= content.len()).then_some(at);
        }
    }
}

fn gif_color_table_bytes(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 0x07) + 1)
    }
}

fn gif_data_end(content: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = usize::from(*content.get(at)?);
        at += 1 + length;
        if length == 0 {
            return Some(at);
        }
    }
}

fn gif_end(content: &[u8]) -> Option<usize> {
    let mut at = GIF_START_BYTES + gif_color_table_bytes(*content.get(10)?);
    let mut has_frame = false;
    loop {
        match *content.get(at)? {
            0x21 => at = gif_data_end(content, at + 2)?,
            0x2c => {
                let colors = gif_color_table_bytes(*content.get(at + 9)?);
                at = gif_data_end(content, at + 11 + colors)?;
                has_frame = true;
            }
            0x3b => return has_frame.then_some(at + 1),
            _ => return None,
        }
    }
}

fn webp_end(content: &[u8]) -> Option<usize> {
    let size = usize::try_from(u32::from_le_bytes(four_bytes(content, 4)?)).ok()?;
    let end = size.checked_add(RIFF_HEADER_BYTES)?;
    let picture = content.get(..end)?;
    let mut at = WEBP_START_BYTES;
    while at < end {
        let length = usize::try_from(u32::from_le_bytes(four_bytes(picture, at + 4)?)).ok()?;
        at = at
            .checked_add(length)?
            .checked_add(RIFF_HEADER_BYTES + length % 2)?;
    }
    (at <= end.next_multiple_of(2)).then_some(end)
}

pub(crate) fn is_damaged(media_type: AttachmentType, content: &[u8]) -> bool {
    let (format, reaches_its_end) = match media_type {
        AttachmentType::Png => (ImageFormat::Png, png_end(content).is_some()),
        AttachmentType::Jpeg => (ImageFormat::Jpeg, jpeg_reaches_its_end(content)),
        AttachmentType::Gif => (ImageFormat::Gif, gif_end(content).is_some()),
        AttachmentType::Webp => (ImageFormat::WebP, webp_end(content).is_some()),
        AttachmentType::Text => return false,
    };
    if !reaches_its_end {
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

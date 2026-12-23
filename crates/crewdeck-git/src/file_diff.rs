use std::ffi::OsString;

use crewdeck_types::{DiffLine, DiffLineKind, MergeFileDiff};

use crate::change::{empty_tree, empty_tree_matches, guarded, guarded_environment};
use crate::process::{self, argv};
use crate::{ChangedFile, FileVersion, Git, Result};

const SUBMODULE_MODE: &str = "160000";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffLimits {
    pub lines: usize,
    pub bytes: usize,
    pub line_bytes: usize,
}

impl Git {
    pub async fn file_diff(&self, file: &ChangedFile, limits: DiffLimits) -> Result<MergeFileDiff> {
        let mut reader = DiffReader::new(limits);
        if file.is_binary() {
            return Ok(reader.finish());
        }
        match (&file.old, &file.new) {
            (Some(old), Some(new)) if !old.is_submodule() && !new.is_submodule() => {
                if old.id != new.id {
                    self.read_change(old, new, &mut reader).await?;
                }
            }
            (old, new) => {
                for (version, kind) in [(old, DiffLineKind::Removed), (new, DiffLineKind::Added)] {
                    if let Some(version) = version {
                        self.read_whole(version, kind, &mut reader).await?;
                    }
                }
            }
        }
        Ok(reader.finish())
    }

    async fn read_change(
        &self,
        old: &FileVersion,
        new: &FileVersion,
        reader: &mut DiffReader,
    ) -> Result<()> {
        let empty_tree = empty_tree(&old.id)?;
        empty_tree_matches(empty_tree, &new.id)?;
        let args = argv![
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--diff-algorithm=default",
            "--unified=3",
            old.id.clone(),
            new.id.clone(),
            "--",
        ];
        self.stream(args, empty_tree, |bytes| reader.feed(bytes))
            .await?;
        reader.end_line();
        Ok(())
    }

    async fn read_whole(
        &self,
        version: &FileVersion,
        kind: DiffLineKind,
        reader: &mut DiffReader,
    ) -> Result<()> {
        reader.whole = Some(kind);
        if version.is_submodule() {
            reader.feed(format!("Subproject commit {}\n", version.id).as_bytes());
        } else {
            let empty_tree = empty_tree(&version.id)?;
            let args = argv!["cat-file", "blob", version.id.clone()];
            self.stream(args, empty_tree, |bytes| reader.feed(bytes))
                .await?;
        }
        if reader.end_line() {
            reader.push(DiffLineKind::NoNewline, String::new(), 0);
        }
        Ok(())
    }

    async fn stream(
        &self,
        args: Vec<OsString>,
        empty_tree: &'static str,
        sink: impl FnMut(&[u8]),
    ) -> Result<()> {
        process::run_streamed(
            self.repo(),
            guarded(args),
            &guarded_environment(empty_tree),
            sink,
        )
        .await
    }
}

impl FileVersion {
    fn is_submodule(&self) -> bool {
        self.mode == SUBMODULE_MODE
    }
}

struct DiffReader {
    limits: DiffLimits,
    whole: Option<DiffLineKind>,
    in_hunks: bool,
    full: bool,
    bytes: usize,
    line: Vec<u8>,
    line_characters: u64,
    diff: MergeFileDiff,
}

impl DiffReader {
    fn new(limits: DiffLimits) -> Self {
        Self {
            limits,
            whole: None,
            in_hunks: false,
            full: false,
            bytes: 0,
            line: Vec::new(),
            line_characters: 0,
            diff: MergeFileDiff::default(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for piece in bytes.split_inclusive(|byte| *byte == b'\n') {
            let ended = piece.ends_with(b"\n");
            let content = if ended {
                &piece[..piece.len() - 1]
            } else {
                piece
            };
            let room = (self.limits.line_bytes + 1).saturating_sub(self.line.len());
            self.line
                .extend_from_slice(&content[..content.len().min(room)]);
            let characters = content.iter().filter(|byte| **byte & 0xC0 != 0x80).count();
            self.line_characters += characters as u64;
            if ended {
                self.take_line();
            }
        }
    }

    fn end_line(&mut self) -> bool {
        let unfinished = self.line_characters > 0 || !self.line.is_empty();
        if unfinished {
            self.take_line();
        }
        unfinished
    }

    fn take_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        let characters = std::mem::take(&mut self.line_characters);
        if let Some(kind) = self.whole {
            let (text, cut) = kept_text(&line, characters, self.limits.line_bytes);
            self.push(kind, text, cut);
            return;
        }
        let Some((marker, content)) = line.split_first() else {
            return;
        };
        let kind = match marker {
            b'@' => DiffLineKind::Hunk,
            _ if !self.in_hunks => return,
            b' ' => DiffLineKind::Context,
            b'+' => DiffLineKind::Added,
            b'-' => DiffLineKind::Removed,
            _ => DiffLineKind::NoNewline,
        };
        self.in_hunks = true;
        let (text, cut) = match kind {
            DiffLineKind::Hunk => kept_text(&line, characters, self.limits.line_bytes),
            DiffLineKind::NoNewline => (String::new(), 0),
            _ => kept_text(
                content,
                characters.saturating_sub(1),
                self.limits.line_bytes,
            ),
        };
        self.push(kind, text, cut);
    }

    fn push(&mut self, kind: DiffLineKind, text: String, cut_characters: u64) {
        let counted = matches!(
            kind,
            DiffLineKind::Context | DiffLineKind::Added | DiffLineKind::Removed
        );
        self.diff.total_lines += u64::from(counted);
        self.full = self.full
            || self.diff.lines.len() >= self.limits.lines
            || self.bytes + text.len() > self.limits.bytes;
        if self.full {
            return;
        }
        self.bytes += text.len();
        self.diff.shown_lines += u64::from(counted);
        self.diff.lines.push(DiffLine {
            kind,
            text,
            cut_characters,
        });
    }

    fn finish(self) -> MergeFileDiff {
        self.diff
    }
}

fn kept_text(line: &[u8], characters: u64, limit: usize) -> (String, u64) {
    if line.len() <= limit {
        return (String::from_utf8_lossy(line).into_owned(), 0);
    }
    let mut end = limit;
    while end > 0 && line[end] & 0xC0 == 0x80 {
        end -= 1;
    }
    let kept = &line[..end];
    let kept_characters = kept.iter().filter(|byte| **byte & 0xC0 != 0x80).count() as u64;
    (
        String::from_utf8_lossy(kept).into_owned(),
        characters.saturating_sub(kept_characters),
    )
}

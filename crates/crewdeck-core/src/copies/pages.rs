use std::fs::{File, OpenOptions};
use std::io::{BufReader, Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MARK_BYTES: usize = 16;
const PAGE_SIZE_AT: usize = 16;
const PAGE_SIZES: std::ops::RangeInclusive<usize> = 512..=65536;

pub(super) type PageMark = [u8; MARK_BYTES];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRun {
    pub first: u32,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Pages {
    pub size: usize,
    pub marks: Vec<PageMark>,
}

fn damaged(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what.to_owned())
}

fn page_size_of(file: &mut File) -> Result<usize> {
    let mut start = [0_u8; PAGE_SIZE_AT + 2];
    file.read_exact(&mut start)?;
    file.seek(SeekFrom::Start(0))?;
    let size = usize::from(u16::from_be_bytes([
        start[PAGE_SIZE_AT],
        start[PAGE_SIZE_AT + 1],
    ]));
    Ok(if size == 1 { 65536 } else { size })
}

impl Pages {
    pub fn of(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let size = page_size_of(&mut file)?;
        if !PAGE_SIZES.contains(&size) {
            return Err(damaged("the copy of the database is damaged"));
        }
        let length = usize::try_from(file.metadata()?.len()).map_err(Error::other)?;
        let mut reader = BufReader::with_capacity(64 * size, file);
        let mut page = vec![0_u8; size];
        let mut marks = Vec::with_capacity(length / size);
        for _ in 0..length / size {
            reader.read_exact(&mut page)?;
            let mut mark = PageMark::default();
            mark.copy_from_slice(&Sha256::digest(&page)[..MARK_BYTES]);
            marks.push(mark);
        }
        Ok(Self { size, marks })
    }

    pub fn id(&self) -> String {
        let mut whole = Sha256::new();
        whole.update(self.size.to_be_bytes());
        for mark in &self.marks {
            whole.update(mark);
        }
        whole
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn count(&self) -> u32 {
        u32::try_from(self.marks.len()).unwrap_or(u32::MAX)
    }

    pub fn changed_since(&self, older: &[PageMark]) -> Vec<PageRun> {
        let mut runs: Vec<PageRun> = Vec::new();
        for (index, mark) in (0_u32..).zip(&self.marks) {
            let same = usize::try_from(index)
                .ok()
                .and_then(|index| older.get(index))
                .is_some_and(|old| old == mark);
            if same {
                continue;
            }
            match runs.last_mut() {
                Some(run) if run.first + run.count == index => run.count += 1,
                _ => runs.push(PageRun {
                    first: index,
                    count: 1,
                }),
            }
        }
        runs
    }

    pub fn written(&self) -> String {
        BASE64.encode(self.marks.concat())
    }
}

pub(super) fn read_marks(written: &str) -> Option<Vec<PageMark>> {
    let bytes = BASE64.decode(written).ok()?;
    let (marks, rest) = bytes.as_chunks::<MARK_BYTES>();
    rest.is_empty().then(|| marks.to_vec())
}

pub(super) fn in_parts(runs: &[PageRun], most: u32) -> Vec<Vec<PageRun>> {
    let mut parts: Vec<Vec<PageRun>> = Vec::new();
    let mut room = 0;
    for run in runs {
        let mut rest = *run;
        while rest.count > 0 {
            if room == 0 {
                parts.push(Vec::new());
                room = most;
            }
            let count = rest.count.min(room);
            if let Some(part) = parts.last_mut() {
                part.push(PageRun {
                    first: rest.first,
                    count,
                });
            }
            rest.first += count;
            rest.count -= count;
            room -= count;
        }
    }
    parts
}

fn bytes_of(run: PageRun, size: usize) -> Result<(u64, usize)> {
    let size = u64::try_from(size).map_err(Error::other)?;
    let length = u64::from(run.count) * size;
    Ok((
        u64::from(run.first) * size,
        usize::try_from(length).map_err(Error::other)?,
    ))
}

pub(super) fn packed(bytes: &[u8]) -> Result<String> {
    let mut packing = ZlibEncoder::new(Vec::new(), Compression::default());
    packing.write_all(bytes)?;
    Ok(BASE64.encode(packing.finish()?))
}

fn unpacked(data: &str, length: usize) -> Result<Vec<u8>> {
    let packed = BASE64
        .decode(data)
        .map_err(|error| damaged(&error.to_string()))?;
    let mut bytes = Vec::with_capacity(length);
    let most = u64::try_from(length).map_err(Error::other)?;
    ZlibDecoder::new(packed.as_slice())
        .take(most + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() != length {
        return Err(damaged("a part of the copy has the wrong length"));
    }
    Ok(bytes)
}

pub(super) fn read_runs(path: &Path, size: usize, runs: &[PageRun]) -> Result<String> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    for run in runs {
        let (from, length) = bytes_of(*run, size)?;
        file.seek(SeekFrom::Start(from))?;
        let start = bytes.len();
        bytes.resize(start + length, 0);
        file.read_exact(&mut bytes[start..])?;
    }
    packed(&bytes)
}

pub(super) struct NewPages {
    file: File,
    size: usize,
}

impl NewPages {
    pub fn start(path: &Path, older: Option<&Path>, size: usize, count: u32) -> Result<Self> {
        if !PAGE_SIZES.contains(&size) {
            return Err(damaged("the other computer named a wrong page size"));
        }
        match older {
            Some(older) => {
                std::fs::copy(older, path)?;
            }
            None => drop(File::create(path)?),
        }
        let file = OpenOptions::new().write(true).open(path)?;
        let (length, _) = bytes_of(
            PageRun {
                first: count,
                count: 0,
            },
            size,
        )?;
        file.set_len(length)?;
        Ok(Self { file, size })
    }

    pub fn write(&mut self, runs: &[PageRun], data: &str) -> Result<()> {
        let count = runs.iter().map(|run| run.count).sum();
        let (_, length) = bytes_of(PageRun { first: 0, count }, self.size)?;
        let bytes = unpacked(data, length)?;
        let mut rest = bytes.as_slice();
        for run in runs {
            let (at, length) = bytes_of(*run, self.size)?;
            let (now, later) = rest.split_at(length);
            self.file.seek(SeekFrom::Start(at))?;
            self.file.write_all(now)?;
            rest = later;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        self.file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::{PageRun, in_parts};

    #[test]
    fn a_long_list_of_pages_is_sent_in_parts_of_a_fixed_size() {
        let run = |first, count| PageRun { first, count };
        let parts = in_parts(&[run(0, 5), run(9, 1), run(20, 3)], 4);
        let expected = vec![
            vec![run(0, 4)],
            vec![run(4, 1), run(9, 1), run(20, 2)],
            vec![run(22, 1)],
        ];
        assert_eq!(parts, expected);
        assert!(in_parts(&[], 4).is_empty());
    }
}

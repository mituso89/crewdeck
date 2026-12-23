use std::collections::HashMap;
use std::ffi::{OsStr, OsString};

use crewdeck_types::FileChange;

use crate::process::{self, argv};
use crate::{Error, Git, Result, git_path, nul_field, parse_review_numstat_count};

const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";
const ABSENT_MODE: &str = "000000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion {
    pub mode: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineCounts {
    pub added: u64,
    pub removed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: FileChange,
    pub old: Option<FileVersion>,
    pub new: Option<FileVersion>,
    pub counts: Option<LineCounts>,
}

impl ChangedFile {
    #[must_use]
    pub fn is_binary(&self) -> bool {
        self.counts.is_none()
    }

    #[must_use]
    pub fn has_secret_name(&self) -> bool {
        std::iter::once(&self.path)
            .chain(&self.old_path)
            .any(|path| crate::is_secret_file_name(path.as_ref()))
    }
}

impl Git {
    pub async fn changed_files(&self, base_head: &str, head: &str) -> Result<Vec<ChangedFile>> {
        let empty_tree = empty_tree(base_head)?;
        empty_tree_matches(empty_tree, head)?;
        let output = process::run_with_env(
            self.repo(),
            guarded(argv![
                "diff",
                "--raw",
                "--numstat",
                "-z",
                "--no-abbrev",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-relative",
                "--submodule=short",
                "--ignore-submodules=none",
                "--find-renames=50%",
                "--diff-algorithm=default",
                format!("{base_head}...{head}"),
                "--",
            ]),
            &guarded_environment(empty_tree),
        )
        .await?;
        parse_changed_files(&output.stdout)
    }
}

fn is_object_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn empty_tree(id: &str) -> Result<&'static str> {
    if !is_object_id(id) {
        return Err(Error::Invalid(format!("`{id}` is not a full commit id")));
    }
    Ok(if id.len() == EMPTY_TREE_SHA1.len() {
        EMPTY_TREE_SHA1
    } else {
        EMPTY_TREE_SHA256
    })
}

pub(crate) fn empty_tree_matches(expected: &'static str, id: &str) -> Result<()> {
    if empty_tree(id)? == expected {
        Ok(())
    } else {
        Err(Error::Invalid(format!(
            "`{id}` uses another object format than its base"
        )))
    }
}

pub(crate) fn guarded(args: Vec<OsString>) -> Vec<OsString> {
    let mut command = argv![
        "--no-pager",
        "--no-replace-objects",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.attributesFile=",
        "-c",
        "diff.external=",
        "-c",
        "diff.orderFile=/dev/null",
        "-c",
        "diff.suppressBlankEmpty=false",
        "-c",
        "diff.interHunkContext=0",
    ];
    command.extend(args);
    command
}

pub(crate) fn guarded_environment(empty_tree: &'static str) -> [(&'static str, &'static OsStr); 4] {
    [
        ("GIT_ATTR_SOURCE", OsStr::new(empty_tree)),
        ("GIT_ATTR_NOSYSTEM", OsStr::new("1")),
        ("GIT_NO_LAZY_FETCH", OsStr::new("1")),
        ("GIT_ALLOW_PROTOCOL", OsStr::new("")),
    ]
}

fn malformed() -> Error {
    Error::MalformedOutput("unexpected git changed file record".to_owned())
}

fn next_field<'a>(bytes: &'a [u8], position: &mut usize) -> Result<&'a [u8]> {
    let (field, next) = nul_field(bytes, *position).ok_or_else(malformed)?;
    *position = next;
    Ok(field)
}

fn shown(path: &[u8]) -> String {
    git_path(path).to_string_lossy().into_owned()
}

fn parse_changed_files(bytes: &[u8]) -> Result<Vec<ChangedFile>> {
    let mut entries = Vec::new();
    let mut counts = HashMap::new();
    let mut position = 0;
    while position < bytes.len() {
        let field = next_field(bytes, &mut position)?;
        if let Some(raw) = field.strip_prefix(b":") {
            let raw = std::str::from_utf8(raw).map_err(|error| {
                Error::MalformedOutput(format!("git changed file record was not UTF-8: {error}"))
            })?;
            let [old_mode, new_mode, old_id, new_id, status] =
                raw.split(' ').collect::<Vec<_>>()[..]
            else {
                return Err(malformed());
            };
            let kind = match status.as_bytes().first() {
                Some(b'A') => FileChange::Added,
                Some(b'M') => FileChange::Modified,
                Some(b'D') => FileChange::Deleted,
                Some(b'R') => FileChange::Renamed,
                Some(b'T') => FileChange::TypeChanged,
                _ => return Err(malformed()),
            };
            let first = next_field(bytes, &mut position)?;
            let (old_path, path) = if kind == FileChange::Renamed {
                (Some(shown(first)), next_field(bytes, &mut position)?)
            } else {
                (None, first)
            };
            let version = |mode: &str, id: &str| {
                (mode != ABSENT_MODE).then(|| FileVersion {
                    mode: mode.to_owned(),
                    id: id.to_owned(),
                })
            };
            entries.push((
                path,
                ChangedFile {
                    path: shown(path),
                    old_path,
                    kind,
                    old: version(old_mode, old_id),
                    new: version(new_mode, new_id),
                    counts: None,
                },
            ));
            continue;
        }
        let mut columns = field.splitn(3, |byte| *byte == b'\t');
        let (Some(added), Some(removed), Some(path)) =
            (columns.next(), columns.next(), columns.next())
        else {
            return Err(malformed());
        };
        let added = parse_review_numstat_count(added)?;
        let removed = parse_review_numstat_count(removed)?;
        let path = if path.is_empty() {
            next_field(bytes, &mut position)?;
            next_field(bytes, &mut position)?
        } else {
            path
        };
        counts.insert(
            path,
            added
                .zip(removed)
                .map(|(added, removed)| LineCounts { added, removed }),
        );
    }
    entries
        .into_iter()
        .map(|(path, mut file)| {
            file.counts = counts.remove(path).ok_or_else(malformed)?;
            Ok(file)
        })
        .collect()
}

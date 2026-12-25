use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use crewdeck_types::FileChange;
use tempfile::TempDir;

use crate::process::{self, Place, argv};
use crate::{Error, Git, Result, git_path, nul_field, parse_review_numstat_count, stdout_line};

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
        let output = self
            .guarded([base_head, head])
            .await?
            .run(argv![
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
            ])
            .await?;
        parse_changed_files(&output.stdout)
    }

    pub(crate) async fn guarded(&self, ids: [&str; 2]) -> Result<GuardedGit> {
        let format = object_format(ids[0])?;
        if object_format(ids[1])? != format {
            return Err(Error::Invalid(format!(
                "`{}` and `{}` use different object formats",
                ids[0], ids[1]
            )));
        }
        let common = self
            .run(self.repo(), argv!["rev-parse", "--git-common-dir"])
            .await?;
        let common = std::path::absolute(self.repo().join(stdout_line(common)?))?;
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join("refs"))?;
        std::fs::write(dir.path().join("HEAD"), "ref: refs/heads/none\n")?;
        let config = dir.path().join("config");
        std::fs::write(
            &config,
            format!(
                "[core]\nrepositoryFormatVersion = 1\nbare = true\nattributesFile =\ncommitGraph = false\n[extensions]\nobjectFormat = {format}\n"
            ),
        )?;
        Ok(GuardedGit {
            dir,
            config,
            objects: common.join("objects"),
            shallow: common.join("shallow"),
        })
    }
}

pub(crate) struct GuardedGit {
    dir: TempDir,
    config: PathBuf,
    objects: PathBuf,
    shallow: PathBuf,
}

impl GuardedGit {
    fn environment(&self) -> [(&'static str, &OsStr); 6] {
        [
            ("GIT_DIR", self.dir.path().as_os_str()),
            ("GIT_OBJECT_DIRECTORY", self.objects.as_os_str()),
            ("GIT_SHALLOW_FILE", self.shallow.as_os_str()),
            ("GIT_CONFIG_GLOBAL", self.config.as_os_str()),
            ("GIT_CONFIG_NOSYSTEM", OsStr::new("1")),
            ("GIT_ATTR_NOSYSTEM", OsStr::new("1")),
        ]
    }

    pub(crate) async fn run(&self, args: Vec<OsString>) -> Result<process::Executed> {
        process::execute(&Place::trusted(self.dir.path()), args, &self.environment())
            .await?
            .require_success()
    }

    pub(crate) async fn execute_with_rules_of(
        &self,
        commit: &str,
        args: Vec<OsString>,
    ) -> Result<process::Executed> {
        let mut environment = self.environment().to_vec();
        environment.push(("GIT_ATTR_SOURCE", OsStr::new(commit)));
        process::execute(&Place::trusted(self.dir.path()), args, &environment).await
    }

    pub(crate) async fn stream(&self, args: Vec<OsString>, sink: impl FnMut(&[u8])) -> Result<()> {
        process::run_streamed(
            &Place::trusted(self.dir.path()),
            args,
            &self.environment(),
            sink,
        )
        .await
    }
}

fn object_format(id: &str) -> Result<&'static str> {
    match id.len() {
        40 if id.bytes().all(|byte| byte.is_ascii_hexdigit()) => Ok("sha1"),
        64 if id.bytes().all(|byte| byte.is_ascii_hexdigit()) => Ok("sha256"),
        _ => Err(Error::Invalid(format!("`{id}` is not a full object id"))),
    }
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

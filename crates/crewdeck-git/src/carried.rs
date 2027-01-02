use std::path::Path;

use crewdeck_types::TaskId;

use crate::moved::not_on_origin;
use crate::process::argv;
use crate::{Error, Git, Result, stdout_line, without_credentials};

const CARRIED_PREFIX: &str = "refs/crewdeck/carried/";
const LFS_POINTER_LIMIT: usize = 1024;
const LFS_VERSIONS: [&str; 3] = [
    "https://git-lfs.github.com/spec/v1",
    "https://hawser.github.com/spec/v1",
    "http://git-media.io/v/2",
];
const FILES_READ_TOGETHER: usize = 4096;

struct SmallFile {
    id: String,
    size: usize,
    name: String,
}

fn carried_ref(task_id: TaskId) -> String {
    format!("{CARRIED_PREFIX}{task_id}")
}

fn require_commit_id(text: &str) -> Result<()> {
    if matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(());
    }
    Err(Error::MovedTaskUnreadable {
        reason: "it does not name a commit".to_owned(),
    })
}

fn small_file(line: &[u8]) -> Option<SmallFile> {
    let line = String::from_utf8_lossy(line);
    let mut facts = line.splitn(4, ' ');
    let id = facts.next()?.to_owned();
    if facts.next()? != "blob" {
        return None;
    }
    let size = facts.next()?.parse::<usize>().ok()?;
    let name = facts.next().unwrap_or_default().to_owned();
    (size <= LFS_POINTER_LIMIT).then_some(SmallFile { id, size, name })
}

fn is_lfs_pointer(content: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(content) else {
        return false;
    };
    let mut lines = text.trim().lines();
    let names_a_version = lines
        .next()
        .and_then(|line| line.strip_prefix("version "))
        .is_some_and(|version| LFS_VERSIONS.contains(&version));
    names_a_version
        && lines
            .filter_map(|line| line.strip_prefix("oid sha256:"))
            .any(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

impl Git {
    pub async fn lfs_files_not_on_origin(&self, start: &str) -> Result<Vec<String>> {
        let folder = tempfile::Builder::new()
            .prefix("crewdeck-lfs-look-")
            .tempdir_in(&self.worktrees)?;
        let wanted = folder.path().join("wanted");
        let mut args = argv!["rev-list", "--objects"];
        args.extend(not_on_origin(start));
        self.execute_to_file(&self.repo, args, std::fs::File::create(&wanted)?)
            .await?
            .require_success()?;
        let check = argv![
            "cat-file",
            "--batch-check=%(objectname) %(objecttype) %(objectsize) %(rest)",
        ];
        let listed = self.run_with_input(&self.repo, check, &wanted, &[]).await?;
        let small = listed
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(small_file)
            .collect::<Vec<_>>();
        let mut found = Vec::new();
        for files in small.chunks(FILES_READ_TOGETHER) {
            let ids = files
                .iter()
                .map(|file| format!("{}\n", file.id))
                .collect::<String>();
            std::fs::write(&wanted, ids)?;
            let read = self
                .run_with_input(&self.repo, argv!["cat-file", "--batch"], &wanted, &[])
                .await?;
            let mut rest = read.stdout.as_slice();
            for file in files {
                let content = rest
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .and_then(|end| rest.get(end + 1..))
                    .and_then(|after| after.split_at_checked(file.size))
                    .ok_or_else(|| {
                        Error::MalformedOutput(format!("cat-file --batch for {}", file.id))
                    })?;
                if is_lfs_pointer(content.0) {
                    found.push(file.name.clone());
                }
                rest = content.1.get(1..).unwrap_or_default();
            }
        }
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    pub async fn origin_shown(&self) -> Result<String> {
        let output = self
            .execute(&self.repo, argv!["config", "--get", "remote.origin.url"])
            .await?;
        if !output.status.success() {
            return Err(Error::NoOriginRemote);
        }
        Ok(without_credentials(&stdout_line(output)?))
    }

    pub async fn knows_commit(&self, commit: &str) -> Result<bool> {
        require_commit_id(commit)?;
        let output = self
            .execute(
                &self.repo,
                argv!["cat-file", "-e", format!("{commit}^{{commit}}")],
            )
            .await?;
        Ok(output.status.success())
    }

    pub async fn refresh_from_origin(&self) -> Result<()> {
        self.fetch_remote_heads().await?;
        Ok(())
    }

    pub async fn base_fits_moved_work(&self, base: &str, fork: &str) -> Result<()> {
        self.validate_base_name(base).await?;
        if self.commit_of(&self.base_ref(base).await?).await?.is_none() {
            return Err(Error::MovedTaskBaseMissing {
                base: base.to_owned(),
            });
        }
        if !self.base_contains(base, fork).await? {
            return Err(Error::BaseBehindMovedTask {
                base: base.to_owned(),
            });
        }
        Ok(())
    }

    pub async fn pack_move(
        &self,
        task_id: TaskId,
        commit: &str,
        fork: &str,
        file: &Path,
    ) -> Result<()> {
        require_commit_id(commit)?;
        require_commit_id(fork)?;
        let reference = carried_ref(task_id);
        self.run(
            &self.repo,
            argv!["update-ref", reference.clone(), commit.to_owned()],
        )
        .await?;
        let packed = self
            .run(
                &self.repo,
                argv![
                    "bundle",
                    "create",
                    "--quiet",
                    file.to_path_buf(),
                    reference,
                    format!("^{fork}"),
                ],
            )
            .await;
        self.forget_carried(task_id).await?;
        packed.map(drop)
    }

    pub async fn unpack_move(&self, task_id: TaskId, commit: &str, file: &Path) -> Result<()> {
        require_commit_id(commit)?;
        let reference = carried_ref(task_id);
        let fetched = self
            .execute(
                &self.repo,
                argv![
                    "-c",
                    "protocol.file.allow=always",
                    "-c",
                    "fetch.fsckObjects=true",
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--recurse-submodules=no",
                    "--refmap=",
                    file.to_path_buf(),
                    format!("+{reference}:{reference}"),
                ],
            )
            .await?;
        if !fetched.status.success() {
            return Err(Error::MovedTaskUnreadable {
                reason: "its package is damaged or does not fit this repository".to_owned(),
            });
        }
        if self.commit_of(&reference).await?.as_deref() != Some(commit) {
            self.forget_carried(task_id).await?;
            return Err(Error::MovedTaskUnreadable {
                reason: "another commit arrived than the one that was sent".to_owned(),
            });
        }
        Ok(())
    }

    pub async fn forget_carried(&self, task_id: TaskId) -> Result<()> {
        self.run(&self.repo, argv!["update-ref", "-d", carried_ref(task_id)])
            .await?;
        Ok(())
    }
}

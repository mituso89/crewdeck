use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crewdeck_types::FileChange;

use crate::process::argv;
use crate::{ChangedFile, FileVersion, Git, Result, git_path, stdout_line};

const RENAMED_MESSAGE: &str = "crewdeck: the task's files under their names in the second target";

struct Removal {
    commit: String,
    before: String,
    names: HashSet<String>,
}

struct NewName {
    old: String,
    new: String,
    version: FileVersion,
}

impl Git {
    pub(crate) async fn with_names_in(
        &self,
        target: &str,
        start: &str,
        brought: &str,
    ) -> Result<Option<String>> {
        let there = self.file_names(target).await?;
        self.fetch_missing_files_of(&[start, brought]).await?;
        let missing = self
            .changed_files(start, brought)
            .await?
            .into_iter()
            .filter(|file| {
                matches!(file.kind, FileChange::Added | FileChange::Renamed)
                    && !there.contains(&file.path)
            })
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return Ok(None);
        }
        let removals = self.removals(start, target).await?;
        let mut renames = HashMap::new();
        let mut renamed = Vec::new();
        for ChangedFile { path, new, .. } in missing {
            let Some(version) = new else {
                continue;
            };
            let new_name = self
                .name_now(&path, &there, &removals, &mut renames)
                .await?;
            if let Some(new) = new_name {
                renamed.push(NewName {
                    old: path,
                    new,
                    version,
                });
            }
        }
        if renamed.is_empty() {
            return Ok(None);
        }
        self.commit_with_names(start, brought, &renamed)
            .await
            .map(Some)
    }

    async fn file_names(&self, commit: &str) -> Result<HashSet<String>> {
        let listed = self
            .guarded([commit, commit])
            .await?
            .run(argv![
                "ls-tree",
                "-r",
                "-z",
                "--name-only",
                commit.to_owned()
            ])
            .await?;
        Ok(names(&listed.stdout).collect())
    }

    async fn removals(&self, start: &str, target: &str) -> Result<Vec<Removal>> {
        let log = self
            .guarded([start, target])
            .await?
            .run(argv![
                "log",
                "--first-parent",
                "--diff-merges=first-parent",
                "--no-renames",
                "--diff-filter=D",
                "--name-only",
                "--format=/%H %P",
                "-z",
                format!("{start}..{target}"),
                "--",
            ])
            .await?;
        let mut removals: Vec<Removal> = Vec::new();
        for field in names(&log.stdout) {
            let field = field.trim_start_matches('\n');
            if let Some(ids) = field.strip_prefix('/') {
                let mut ids = ids.split(' ').map(str::to_owned);
                if let (Some(commit), Some(before)) = (ids.next(), ids.next()) {
                    removals.push(Removal {
                        commit,
                        before,
                        names: HashSet::new(),
                    });
                }
            } else if let Some(removal) = removals.last_mut() {
                removal.names.insert(field.to_owned());
            }
        }
        Ok(removals)
    }

    async fn name_now(
        &self,
        path: &str,
        there: &HashSet<String>,
        removals: &[Removal],
        renames: &mut HashMap<usize, HashMap<String, String>>,
    ) -> Result<Option<String>> {
        let mut name = path.to_owned();
        let mut later = removals.len();
        while !there.contains(&name) {
            let Some(at) = removals[..later]
                .iter()
                .position(|removal| removal.names.contains(&name))
            else {
                return Ok(None);
            };
            let renames_there = match renames.entry(at) {
                Entry::Occupied(known) => known.into_mut(),
                Entry::Vacant(place) => place.insert(self.renames_of(&removals[at]).await?),
            };
            let Some(new) = renames_there.get(&name) else {
                return Ok(None);
            };
            name.clone_from(new);
            later = at;
        }
        Ok(Some(name))
    }

    async fn renames_of(&self, removal: &Removal) -> Result<HashMap<String, String>> {
        let Removal { commit, before, .. } = removal;
        self.fetch_missing_files_of(&[before, commit]).await?;
        Ok(self
            .changed_files(before, commit)
            .await?
            .into_iter()
            .filter_map(|file| Some((file.old_path?, file.path)))
            .collect())
    }

    async fn commit_with_names(
        &self,
        start: &str,
        brought: &str,
        renamed: &[NewName],
    ) -> Result<String> {
        let temporary = tempfile::Builder::new()
            .prefix("crewdeck-index-")
            .tempdir()?;
        let index = temporary.path().join("index");
        let changes = temporary.path().join("changes");
        std::fs::write(&changes, index_changes(renamed))?;
        let environment = [("GIT_INDEX_FILE", index.as_os_str())];
        self.run_with_env(
            self.repo(),
            argv!["read-tree", brought.to_owned()],
            &environment,
        )
        .await?;
        self.run_with_input(
            self.repo(),
            argv!["update-index", "-z", "--index-info"],
            &changes,
            &environment,
        )
        .await?;
        let tree = stdout_line(
            self.run_with_env(self.repo(), argv!["write-tree"], &environment)
                .await?,
        )?;
        let author = self.merge_author().await?;
        let date = self.commit_date(brought).await?;
        self.join_commit(&author, date, &tree, &[start], RENAMED_MESSAGE)
            .await
    }
}

fn names(listed: &[u8]) -> impl Iterator<Item = String> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| git_path(name).to_string_lossy().into_owned())
}

fn index_changes(renamed: &[NewName]) -> String {
    let mut changes = String::new();
    for NewName { old, new, version } in renamed {
        let FileVersion { mode, id } = version;
        let absent = "0".repeat(id.len());
        let _ = write!(changes, "0 {absent}\t{old}\0{mode} {id}\t{new}\0");
    }
    changes
}

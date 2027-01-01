use std::io::Result;
use std::path::{Path, PathBuf};

use crewdeck_types::{ComputerId, DeviceId, ProjectId, TakenOver, TaskId};
use serde::{Deserialize, Serialize};

use super::wire::CopiedProject;
use super::{read_json, write_json};

const COPIES_FOLDER: &str = "copies";
pub(super) const TAKEN_FOLDER: &str = "taken-over";
const LIST_FILE: &str = "copy.json";
const CHECKED_FILE: &str = "next.db";
const TOLD_FILE: &str = "told.json";
const NO_FOLDER_YET: &str = "no-folder-yet";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CopyList {
    pub device_id: DeviceId,
    pub copy: String,
    pub made_at_ms: i64,
    pub take_over_number: i64,
    pub projects: Vec<CopiedProject>,
    pub works: Vec<KeptWork>,
    pub left_out: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeptWork {
    pub task_id: TaskId,
    pub project_id: ProjectId,
    pub key: String,
    pub mark: String,
    pub base: String,
    pub head: String,
    pub commits: KeptCommits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum KeptCommits {
    OnlyTheStart,
    Bundle,
    Secret { file: String },
}

impl CopyList {
    pub fn all_left_out(&self) -> Vec<String> {
        let mut left_out = self.left_out.clone();
        for work in &self.works {
            if let KeptCommits::Secret { file } = &work.commits {
                left_out.push(format!(
                    "The commits of {} are not in the copy, because they hold {file}",
                    work.key
                ));
            }
        }
        left_out
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CopyFolder(PathBuf);

impl CopyFolder {
    pub fn of(data_dir: &Path, computer_id: ComputerId) -> Self {
        Self(data_dir.join(COPIES_FOLDER).join(computer_id.to_string()))
    }

    pub fn database(&self, copy: &str) -> PathBuf {
        self.0.join(format!("{copy}.db"))
    }

    pub fn checked_database(&self) -> PathBuf {
        self.0.join(CHECKED_FILE)
    }

    pub fn commits(&self) -> PathBuf {
        self.0.join("commits")
    }

    pub fn bundle(&self, task_id: TaskId, mark: &str) -> PathBuf {
        self.commits().join(format!("{task_id}-{mark}.bundle"))
    }

    pub fn bundles(&self, list: &CopyList) -> Vec<PathBuf> {
        list.works
            .iter()
            .filter(|work| work.commits == KeptCommits::Bundle)
            .map(|work| self.bundle(work.task_id, &work.mark))
            .collect()
    }

    pub fn list(&self) -> Option<CopyList> {
        read_json(&self.0.join(LIST_FILE))
            .filter(|list: &CopyList| self.database(&list.copy).exists())
    }

    pub fn save_list(&self, list: &CopyList) -> Result<()> {
        write_json(&self.0.join(LIST_FILE), list)
    }

    pub fn switch_to(&self, list: &CopyList) -> Result<()> {
        let checked = self.checked_database();
        if checked.exists() {
            std::fs::rename(checked, self.database(&list.copy))?;
        }
        self.save_list(list)?;
        let mut named = self.bundles(list);
        named.extend([
            self.commits(),
            self.0.join(LIST_FILE),
            self.database(&list.copy),
        ]);
        for folder in [self.0.clone(), self.commits()] {
            for entry in std::fs::read_dir(folder)? {
                let path = entry?.path();
                if !named.contains(&path) {
                    std::fs::remove_file(path)?;
                }
            }
        }
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        remove_folder(&self.0)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TakenFolder(PathBuf);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Told {
    pub address: String,
    pub done: bool,
    pub there: Option<TakenOver>,
}

impl TakenFolder {
    pub fn of(data_dir: &Path, computer_id: ComputerId) -> Self {
        Self(data_dir.join(TAKEN_FOLDER).join(computer_id.to_string()))
    }

    pub fn main_data_dir(data_dir: &Path) -> Option<PathBuf> {
        if !data_dir.join(TOLD_FILE).exists() {
            return None;
        }
        data_dir.ancestors().nth(2).map(Path::to_path_buf)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn being_made(&self) -> Self {
        Self(self.0.with_extension("new"))
    }

    pub fn copy(&self) -> CopyFolder {
        CopyFolder(self.0.clone())
    }

    pub fn no_folder_yet(&self) -> PathBuf {
        self.0.join(NO_FOLDER_YET)
    }

    pub fn told(&self) -> Option<Told> {
        read_json(&self.0.join(TOLD_FILE))
    }

    pub fn save_told(&self, told: &Told) -> Result<()> {
        write_json(&self.0.join(TOLD_FILE), told)
    }

    pub fn remove(&self) -> Result<()> {
        remove_folder(&self.0)
    }
}

fn remove_folder(path: &Path) -> Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

use std::path::{Path, PathBuf};

use crewdeck_store::Reader;

#[derive(Debug, Clone, Default)]
pub struct Folders(Vec<PathBuf>);

impl Folders {
    pub fn read(reader: &Reader, data_dir: &Path) -> crewdeck_store::Result<Self> {
        let projects = reader.projects()?;
        let named = projects
            .into_iter()
            .map(|project| PathBuf::from(project.repo_path))
            .chain([data_dir.to_path_buf()]);
        let mut folders = Vec::new();
        for folder in named {
            folders.extend(folder.canonicalize().ok().filter(|real| *real != folder));
            folders.push(folder);
        }
        Ok(Self(folders))
    }

    pub(crate) fn hold(&self, path: &Path) -> bool {
        self.0.iter().any(|folder| path.starts_with(folder))
    }

    pub(crate) fn names(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.to_string_lossy().into_owned())
            .collect()
    }
}

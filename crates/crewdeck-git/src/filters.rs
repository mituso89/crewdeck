use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crewdeck_types::TaskId;
use tempfile::TempDir;

use crate::guard::{Setting, Settings, quoted, started_in};
use crate::process::{self, Executed, argv};
use crate::settings::names_a_program;
use crate::{Error, Git, Result, comparable_path};

const LFS_COMMANDS: [&str; 8] = [
    "clean -- %f",
    "clean %f",
    "smudge -- %f",
    "smudge %f",
    "smudge --skip -- %f",
    "smudge --skip %f",
    "filter-process",
    "filter-process --skip",
];
const COMMAND_KEYS: [&str; 3] = ["clean", "smudge", "process"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Driver {
    pub(crate) name: String,
    commands: Vec<(String, String)>,
    is_lfs: bool,
}

impl Driver {
    pub(crate) fn all(configured: &[Setting], lfs_is_installed: bool) -> Vec<Self> {
        let mut drivers = Vec::<Self>::new();
        let lfs_is_changed = configured.iter().any(|setting| {
            setting.of_task && setting.key.starts_with("lfs.") && names_a_program(&setting.key)
        });
        for setting in configured {
            let Some((name, key)) = setting
                .key
                .strip_prefix("filter.")
                .and_then(|rest| rest.rsplit_once('.'))
                .filter(|(_, key)| COMMAND_KEYS.contains(key))
            else {
                continue;
            };
            let index = drivers
                .iter()
                .position(|driver| driver.name == name)
                .unwrap_or_else(|| {
                    drivers.push(Self {
                        name: name.to_owned(),
                        commands: Vec::new(),
                        is_lfs: false,
                    });
                    drivers.len() - 1
                });
            let commands = &mut drivers[index].commands;
            commands.retain(|(earlier, _)| earlier != key);
            if !setting.value.is_empty() {
                commands.push((key.to_owned(), setting.value.clone()));
            }
        }
        drivers.retain(|driver| !driver.commands.is_empty());
        for driver in &mut drivers {
            driver.is_lfs = lfs_is_installed
                && !lfs_is_changed
                && driver.commands.iter().all(|(_, command)| is_lfs(command));
        }
        drivers
    }

    pub(crate) fn is_refused(&self) -> bool {
        !self.is_lfs
    }

    pub(crate) fn settings(&self, lfs_folder: &Path) -> Settings {
        let key = |setting: &str| format!("filter.{}.{setting}", self.name);
        self.commands
            .iter()
            .map(|(setting, command)| {
                let folder = quoted(lfs_folder);
                let folder = if setting == "process" {
                    folder
                } else {
                    folder.replace('%', "%%")
                };
                (key(setting), started_in(&folder, command))
            })
            .collect()
    }

    pub(crate) fn refusal(&self) -> Settings {
        let mut settings = self.switched_off();
        settings.push((format!("filter.{}.required", self.name), "true".to_owned()));
        settings
    }

    pub(crate) fn switched_off(&self) -> Settings {
        COMMAND_KEYS
            .map(|setting| (format!("filter.{}.{setting}", self.name), String::new()))
            .into()
    }
}

#[derive(Default)]
pub(crate) struct FilterSettings {
    pub(crate) settings: Settings,
    pub(crate) refused: Vec<String>,
    pub(crate) lfs_folder: Option<TempDir>,
}

impl FilterSettings {
    pub(crate) fn of(drivers: Vec<Driver>) -> Result<Self> {
        let mut filters = Self::default();
        for driver in drivers {
            if driver.is_refused() {
                filters.settings.extend(driver.refusal());
                filters.refused.push(driver.name);
                continue;
            }
            let folder = match filters.lfs_folder.take() {
                Some(folder) => folder,
                None => empty_folder()?,
            };
            filters.settings.extend(driver.settings(folder.path()));
            filters.lfs_folder = Some(folder);
        }
        Ok(filters)
    }
}

fn is_lfs(command: &str) -> bool {
    command
        .strip_prefix("git-lfs ")
        .or_else(|| command.strip_prefix("git lfs "))
        .is_some_and(|arguments| LFS_COMMANDS.contains(&arguments))
}

pub(crate) trait WorkIn {
    fn work_in(self, place: impl FnOnce() -> String) -> Self;
}

impl<T> WorkIn for Result<T> {
    fn work_in(self, place: impl FnOnce() -> String) -> Self {
        self.map_err(|error| match error {
            Error::FilterNotRun { filter, .. } => Error::FilterNotRun {
                filter,
                work: place(),
            },
            error => error,
        })
    }
}

pub(crate) fn in_task_folder(task_id: TaskId, folder: &Path) -> String {
    format!(
        "the work of task {task_id} is still in its task folder {}",
        folder.display()
    )
}

impl Git {
    pub(crate) fn stopped_by_filter(
        &self,
        dir: &Path,
        output: &Executed,
        refused: &[String],
    ) -> Result<()> {
        if output.status.success() {
            return Ok(());
        }
        let stopped = |name: &&String| {
            let clean = format!("clean filter '{name}' failed");
            let smudge = format!("smudge filter {name} failed");
            output.stderr.contains(&clean) || output.stderr.contains(&smudge)
        };
        match refused.iter().find(stopped) {
            Some(filter) => Err(self.filter_not_run(dir, filter)),
            None => Ok(()),
        }
    }

    fn filter_not_run(&self, dir: &Path, filter: &str) -> Error {
        let task = self.crew_folder(dir).and_then(|folder| {
            let name = folder.file_name()?.to_str()?;
            Some((name.parse::<TaskId>().ok()?, folder))
        });
        Error::FilterNotRun {
            filter: filter.to_owned(),
            work: match task {
                Some((task_id, folder)) => in_task_folder(task_id, &folder),
                None => "no work was removed".to_owned(),
            },
        }
    }

    fn stop_at_refused(&self, dir: &Path, attributes: &[u8], refused: &[String]) -> Result<()> {
        let fields = attributes.split(|byte| *byte == 0).collect::<Vec<_>>();
        let used = fields
            .as_chunks::<3>()
            .0
            .iter()
            .find_map(|[_, _, value]| refused.iter().find(|name| name.as_bytes() == *value));
        used.map_or(Ok(()), |filter| Err(self.filter_not_run(dir, filter)))
    }

    pub(crate) async fn drivers(&self, configured: &[Setting]) -> Result<Vec<Driver>> {
        let names_lfs = configured
            .iter()
            .any(|setting| setting.key.starts_with("filter.") && is_lfs(&setting.value));
        let lfs_is_installed = names_lfs && self.lfs_is_installed().await?;
        Ok(Driver::all(configured, lfs_is_installed))
    }

    async fn lfs_is_installed(&self) -> Result<bool> {
        let mut folders = process::program_folders().await?;
        if let Some(path) = std::env::var_os("PATH") {
            folders.extend(std::env::split_paths(&path).filter(|folder| folder.is_absolute()));
        }
        Ok(self.lfs_is_in(&folders))
    }

    fn lfs_is_in(&self, folders: &[PathBuf]) -> bool {
        let name = format!("git-lfs{}", std::env::consts::EXE_SUFFIX);
        let programs = folders
            .iter()
            .map(|folder| folder.join(&name))
            .filter(|program| program.is_file())
            .collect::<Vec<_>>();
        !programs.is_empty()
            && programs.iter().all(|program| {
                self.crew_folder(program).is_none()
                    && self.crew_folder(&comparable_path(program)).is_none()
            })
    }

    pub(crate) async fn refuse_filters_in(&self, folder: &Path, commits: &[&str]) -> Result<()> {
        let refused = self.refused_drivers(folder).await?;
        if refused.is_empty() {
            return Ok(());
        }
        let list = argv![
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z"
        ];
        self.stop_at_filters(folder, list, &[], true, &refused)
            .await?;
        for commit in commits {
            self.stop_at_filters_of(folder, commit, true, &refused)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn refuse_filters_of(&self, commits: &[&str]) -> Result<()> {
        let refused = self.refused_drivers(self.repo()).await?;
        if refused.is_empty() {
            return Ok(());
        }
        self.fetch_missing_rules_of(commits).await?;
        for commit in commits {
            self.stop_at_filters_of(self.repo(), commit, false, &refused)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn refuse_filters_updating(&self, checkout: &Path, head: &str) -> Result<()> {
        let refused = self.refused_drivers(checkout).await?;
        if refused.is_empty() {
            return Ok(());
        }
        let list = argv!["ls-files", "--cached", "-z"];
        self.stop_at_filters(checkout, list, &[], true, &refused)
            .await?;
        self.stop_at_filters_of(checkout, head, true, &refused)
            .await
    }

    async fn stop_at_filters_of(
        &self,
        dir: &Path,
        commit: &str,
        with_folder: bool,
        refused: &[String],
    ) -> Result<()> {
        let temporary = temporary_folder()?;
        let index = temporary.path().join("index");
        let environment = [("GIT_INDEX_FILE", index.as_os_str())];
        self.run_with_env(dir, argv!["read-tree", commit.to_owned()], &environment)
            .await?;
        let list = argv!["ls-files", "--cached", "-z"];
        self.stop_at_filters(dir, list, &environment, with_folder, refused)
            .await
    }

    async fn stop_at_filters(
        &self,
        dir: &Path,
        list: Vec<OsString>,
        environment: &[(&str, &OsStr)],
        with_folder: bool,
        refused: &[String],
    ) -> Result<()> {
        let files = self.run_with_env(dir, list, environment).await?;
        let temporary = temporary_folder()?;
        let list = temporary.path().join("files");
        std::fs::write(&list, &files.stdout)?;
        let mut checks = vec![argv!["check-attr", "-z", "--stdin", "--cached", "filter"]];
        if with_folder {
            checks.push(argv!["check-attr", "-z", "--stdin", "filter"]);
        }
        for check in checks {
            let attributes = self.run_with_input(dir, check, &list, environment).await?;
            self.stop_at_refused(dir, &attributes.stdout, refused)?;
        }
        Ok(())
    }
}

fn empty_folder() -> Result<TempDir> {
    let mut folder = tempfile::Builder::new();
    folder.prefix("crewdeck-lfs-");
    #[cfg(unix)]
    folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o500));
    Ok(folder.tempdir()?)
}

fn temporary_folder() -> Result<TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("crewdeck-filters-")
        .tempdir()?)
}

#[cfg(test)]
mod tests {
    use super::{Driver, Setting};
    use crate::Git;

    fn configured(settings: &[(&str, &str, bool)]) -> Vec<Setting> {
        settings
            .iter()
            .map(|(key, value, of_task)| Setting {
                key: (*key).to_owned(),
                path: None,
                value: (*value).to_owned(),
                of_task: *of_task,
                file: String::new(),
                ..Setting::default()
            })
            .collect()
    }

    fn refused(settings: &[(&str, &str, bool)], lfs_is_installed: bool) -> bool {
        let drivers = Driver::all(&configured(settings), lfs_is_installed);
        assert_eq!(drivers.len(), 1);
        drivers[0].is_refused()
    }

    #[test]
    fn only_git_lfs_in_its_standard_form_is_started() {
        let standard = [
            ("filter.lfs.clean", "git-lfs clean -- %f", false),
            ("filter.lfs.smudge", "git-lfs smudge -- %f", false),
            ("filter.lfs.process", "git-lfs filter-process", false),
        ];
        assert!(!refused(&standard, true));
        assert!(refused(&standard, false));
        assert!(!refused(
            &[("filter.x.clean", "git lfs clean %f", false)],
            true
        ));
        for command in [
            "git-lfs clean -- %f; true",
            "git-lfs clean -- %f | cat",
            "./git-lfs clean -- %f",
            "tools/git-lfs filter-process",
            "GIT-LFS clean -- %f",
            "git-lfs  clean -- %f",
            "git-lfs env",
            "cat",
        ] {
            assert!(
                refused(&[standard[0], ("filter.lfs.smudge", command, false)], true),
                "{command}"
            );
        }
    }

    #[test]
    fn the_last_value_decides_and_an_emptied_driver_starts_nothing() {
        let lfs = ("filter.a.clean", "git-lfs clean -- %f", false);
        let own = ("filter.a.clean", "cat", true);
        assert!(refused(&[lfs, own], true));
        assert!(!refused(&[own, lfs], true));
        let emptied = configured(&[own, ("filter.a.clean", "", false)]);
        assert!(Driver::all(&emptied, true).is_empty());
    }

    #[test]
    fn git_lfs_programs_named_by_the_task_are_not_started() {
        let lfs = ("filter.lfs.process", "git-lfs filter-process", false);
        let key = "lfs.extension.own.clean";
        assert!(!refused(&[lfs, (key, "own", false)], true));
        assert!(refused(&[lfs, (key, "own", true)], true));
    }

    #[test]
    fn git_lfs_in_a_task_folder_is_not_used() {
        let temp = tempfile::tempdir().expect("temp folder");
        let git = Git::new(temp.path().join("project"), temp.path().join("worktrees"));
        let name = if cfg!(windows) {
            "git-lfs.exe"
        } else {
            "git-lfs"
        };
        let task = temp.path().join("worktrees").join("task").join("bin");
        let system = temp.path().join("bin");
        for folder in [&task, &system] {
            std::fs::create_dir_all(folder).expect("folder");
            std::fs::write(folder.join(name), "").expect("program");
        }
        let empty = temp.path().to_path_buf();

        assert!(git.lfs_is_in(&[system.clone(), empty.clone()]));
        assert!(!git.lfs_is_in(&[empty]));
        assert!(!git.lfs_is_in(&[task.clone(), system.clone()]));
        #[cfg(unix)]
        {
            let link = temp.path().join("link");
            std::os::unix::fs::symlink(&task, &link).expect("link");
            assert!(!git.lfs_is_in(&[link, system.clone()]));
        }
        assert!(!git.lfs_is_in(&[system, task]));
    }
}

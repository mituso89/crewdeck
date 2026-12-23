use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::filters::Driver;
use crate::process::{self, Executed, Place, argv};
use crate::{Error, Git, Result, comparable_path, resolve_git_path};

const NO_HOOKS: &str = "/dev/null";
const TASK_FOLDER_SETTINGS: [(&str, &str); 7] = [
    ("core.hooksPath", NO_HOOKS),
    ("core.fsmonitor", "false"),
    ("submodule.recurse", "false"),
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
    ("merge.verifySignatures", "false"),
    ("log.showSignature", "false"),
];
const PROGRAM_SETTINGS: &str = r"^(filter\..*\.(clean|smudge|process)|lfs\.(standalonetransferagent|(extension|customtransfer|.*\.standalonetransferagent)(\..*)?)|hook\..*\.(command|event)|credential\.(.*\.)?helper|core\.sshcommand)$";
const PROJECT_PROGRAM_SETTINGS: &str = r"^(core\.(hookspath|fsmonitor|sshcommand)|filter\..*\.(clean|smudge|process)|hook\..*\.command|credential\.(.*\.)?helper)$";
const STARTS_NOTHING: [&str; 5] = [
    "check-ref-format",
    "config",
    "for-each-ref",
    "rev-parse",
    "show-ref",
];

pub(crate) type Settings = Vec<(String, String)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Setting {
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) of_task: bool,
}

impl Git {
    pub(crate) async fn execute(&self, dir: &Path, args: Vec<OsString>) -> Result<Executed> {
        self.execute_with_env(dir, args, &[]).await
    }

    pub(crate) async fn execute_with_env(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        environment: &[(&str, &OsStr)],
    ) -> Result<Executed> {
        let (place, args) = self.guard(dir, args).await?;
        let output = process::execute(&place, args, environment).await?;
        self.stopped_by_filter(dir, &output, &place.refused_filters)?;
        Ok(output)
    }

    pub(crate) async fn run_with_input(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        input: &Path,
        environment: &[(&str, &OsStr)],
    ) -> Result<Executed> {
        let (place, args) = self.guard(dir, args).await?;
        let input = std::fs::File::open(input)?;
        process::execute_with_input(&place, args, environment, input.into())
            .await?
            .require_success()
    }

    pub(crate) async fn run_without_filters(
        &self,
        dir: &Path,
        args: Vec<OsString>,
    ) -> Result<Executed> {
        let folder = self
            .crew_folder(dir)
            .ok_or_else(|| Error::Invalid(format!("{} is not a task folder", dir.display())))?;
        let place = self.linked_place(&folder)?;
        let mut settings = self.task_settings(&place, &folder).await?.0;
        let configured = configured(&place, PROGRAM_SETTINGS, true).await?;
        for driver in self.drivers(&configured).await? {
            settings.extend(driver.switched_off());
            settings.push((
                format!("filter.{}.required", driver.name),
                "false".to_owned(),
            ));
        }
        process::execute(&place.with_settings(settings), args, &[])
            .await?
            .require_success()
    }

    pub(crate) async fn refused_drivers(&self, dir: &Path) -> Result<Vec<String>> {
        let configured = match self.crew_folder(dir) {
            Some(folder) if dir != self.repo() => {
                configured(&self.linked_place(&folder)?, PROGRAM_SETTINGS, true).await?
            }
            _ => configured(&Place::trusted(dir), PROGRAM_SETTINGS, false).await?,
        };
        Ok(self
            .drivers(&configured)
            .await?
            .into_iter()
            .filter(Driver::is_refused)
            .map(|driver| driver.name)
            .collect())
    }

    pub(crate) async fn execute_limited(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        limit: usize,
    ) -> Result<Executed> {
        let (place, args) = self.guard(dir, args).await?;
        process::execute_limited(&place, args, limit).await
    }

    pub(crate) async fn execute_to_file(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        stdout: std::fs::File,
    ) -> Result<Executed> {
        let (place, args) = self.guard(dir, args).await?;
        process::execute_to_file(&place, args, stdout).await
    }

    pub(crate) async fn run(&self, dir: &Path, args: Vec<OsString>) -> Result<Executed> {
        self.execute(dir, args).await?.require_success()
    }

    pub(crate) async fn run_with_env(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        environment: &[(&str, &OsStr)],
    ) -> Result<Executed> {
        self.execute_with_env(dir, args, environment)
            .await?
            .require_success()
    }

    pub(crate) async fn run_network(&self, args: Vec<OsString>) -> Result<Executed> {
        process::run_network(&self.project_place(self.repo()).await?, args).await
    }

    pub(crate) async fn add_with_project_hooks(&self, args: Vec<OsString>) -> Result<Executed> {
        let place = Place::trusted(self.repo());
        let hooks = process::execute(&place, argv!["rev-parse", "--git-path", "hooks"], &[])
            .await?
            .require_success()?;
        let hooks = resolve_git_path(self.repo(), &crate::stdout_line(hooks)?);
        let configured = configured(&place, PROGRAM_SETTINGS, false).await?;
        let mut settings = self.project_folder_settings(&configured, self.repo())?;
        settings.retain(|(key, _)| !key.starts_with("hook."));
        settings.push(("core.hooksPath".to_owned(), shown(&hooks)));
        settings.push(("core.fsmonitor".to_owned(), "false".to_owned()));
        settings.extend(self.project_settings(&place).await?);
        process::execute(&place.with_settings(settings), args, &[])
            .await?
            .require_success()
    }

    async fn guard(&self, dir: &Path, mut args: Vec<OsString>) -> Result<(Place, Vec<OsString>)> {
        let command = args.first().cloned().unwrap_or_default();
        if dir != self.repo()
            && let Some(folder) = self.crew_folder(dir)
        {
            if command == "status" {
                args.insert(1, "--ignore-submodules=dirty".into());
            }
            let place = self.linked_place(&folder)?;
            let (settings, refused) = self.task_settings(&place, &folder).await?;
            return Ok((with_refused(place.with_settings(settings), refused), args));
        }
        if command == "merge" || command == "status" {
            let place = Place::trusted(dir);
            let mut settings = self.project_settings(&place).await?;
            let mut refused = Vec::new();
            let configured = configured(&place, PROGRAM_SETTINGS, false).await?;
            for driver in self.drivers(&configured).await? {
                if driver.is_refused() {
                    settings.extend(driver.settings(self.repo()));
                    refused.push(driver.name);
                }
            }
            return Ok((with_refused(place.with_settings(settings), refused), args));
        }
        if command != "worktree" {
            let place = if STARTS_NOTHING.iter().any(|name| command == *name) {
                Place::trusted(dir)
            } else {
                self.project_place(dir).await?
            };
            return Ok((place, args));
        }
        let place = Place::trusted(dir);
        let folder = args
            .last()
            .and_then(|target| self.crew_folder(Path::new(target)))
            .filter(|folder| folder.is_dir());
        let (settings, refused) = match folder {
            Some(folder) => {
                self.task_settings(&self.linked_place(&folder)?, &folder)
                    .await?
            }
            None => self.task_settings(&place, dir).await?,
        };
        Ok((with_refused(place.with_settings(settings), refused), args))
    }

    pub(crate) fn crew_folder(&self, dir: &Path) -> Option<PathBuf> {
        if !dir.is_absolute() || self.worktrees().as_os_str().is_empty() {
            return None;
        }
        let dir = comparable_path(dir);
        let rest = dir
            .strip_prefix(comparable_path(self.worktrees()))
            .ok()?
            .to_path_buf();
        (!rest.as_os_str().is_empty()).then(|| self.worktrees().join(rest))
    }

    async fn project_place(&self, dir: &Path) -> Result<Place> {
        let place = Place::trusted(dir);
        let settings = self.project_settings(&place).await?;
        Ok(if settings.is_empty() {
            place
        } else {
            place.with_settings(settings)
        })
    }

    async fn project_settings(&self, place: &Place) -> Result<Settings> {
        let mut settings = Settings::new();
        for Setting { key, value, .. } in configured(place, PROJECT_PROGRAM_SETTINGS, false).await?
        {
            if !self.names_a_task_folder(&value) {
                continue;
            }
            settings.push(match key.as_str() {
                "core.hookspath" => (key, NO_HOOKS.to_owned()),
                "core.fsmonitor" => (key, "false".to_owned()),
                _ if key.starts_with("hook.") => (
                    format!("{}enabled", key.trim_end_matches("command")),
                    "false".to_owned(),
                ),
                _ => return Err(Error::ProgramInTaskFolder { setting: key }),
            });
        }
        Ok(settings)
    }

    fn names_a_task_folder(&self, value: &str) -> bool {
        if self.worktrees().as_os_str().is_empty() {
            return false;
        }
        let mut value = plain(value);
        if let Some(home) = std::env::home_dir() {
            let home = plain(&shown(&home));
            for name in ["${HOME}", "$HOME", "~"] {
                value = value.replace(&plain(name), &home);
            }
        }
        let named = [
            self.worktrees().to_path_buf(),
            comparable_path(self.worktrees()),
        ]
        .iter()
        .any(|folder| {
            let folder = plain(&shown(folder));
            value
                .match_indices(&folder)
                .any(|(at, _)| value[at + folder.len()..].starts_with('/'))
        });
        named
            || std::iter::once(value.as_str())
                .chain(value.split_whitespace())
                .any(|word| self.crew_folder(&self.repo().join(word)).is_some())
    }

    fn linked_place(&self, folder: &Path) -> Result<Place> {
        let git_dir = own_git_dir(self.repo(), folder)?.ok_or_else(|| Error::GitLinkReplaced {
            path: folder.to_path_buf(),
        })?;
        Ok(Place::linked(folder, git_dir))
    }

    async fn task_settings(&self, place: &Place, folder: &Path) -> Result<(Settings, Vec<String>)> {
        let configured = configured(place, PROGRAM_SETTINGS, folder != self.repo()).await?;
        let mut settings = self.project_folder_settings(&configured, folder)?;
        let mut refused = Vec::new();
        for driver in self.drivers(&configured).await? {
            settings.extend(driver.settings(self.repo()));
            if driver.is_refused() {
                refused.push(driver.name);
            }
        }
        settings
            .extend(TASK_FOLDER_SETTINGS.map(|(name, value)| (name.to_owned(), value.to_owned())));
        Ok((settings, refused))
    }

    fn project_folder_settings(&self, configured: &[Setting], folder: &Path) -> Result<Settings> {
        let mut settings = Settings::new();
        let mut helpers = Settings::new();
        let mut helper_of_task = false;
        let mut ssh_of_task = false;
        let project = quoted(self.repo());
        for Setting {
            key,
            value,
            of_task,
        } in configured
        {
            let (section, last) = (
                key.split('.').next().unwrap_or_default(),
                key.rsplit('.').next().unwrap_or_default(),
            );
            let owned = |value: String| (key.clone(), value);
            if section == "filter" {
                continue;
            }
            if *of_task && section != "hook" {
                helper_of_task |= section == "credential";
                ssh_of_task |= last == "sshcommand";
                continue;
            }
            if section != "hook" && self.names_a_task_folder(value) {
                return Err(Error::ProgramInTaskFolder {
                    setting: key.clone(),
                });
            }
            match (section, last) {
                ("hook", _) => {
                    let name = &key[..key.len() - last.len()];
                    settings.push((format!("{name}enabled"), "false".to_owned()));
                }
                ("credential", _) => helpers.push(owned(match value.strip_prefix('!') {
                    Some(command) => format!("!{}", started_as_project(&project, command)),
                    None => value.clone(),
                })),
                (_, "sshcommand") => {
                    settings.push(owned(if self.names_a_relative_file(value, folder) {
                        started_as_project(&project, value)
                    } else {
                        value.clone()
                    }));
                }
                _ => {}
            }
        }
        if ssh_of_task && !settings.iter().any(|(key, _)| key == "core.sshcommand") {
            settings.push(("core.sshcommand".to_owned(), "ssh".to_owned()));
        }
        if helper_of_task || helpers.iter().any(|(_, value)| value.starts_with('!')) {
            settings.push(("credential.helper".to_owned(), String::new()));
            settings.append(&mut helpers);
        }
        Ok(settings)
    }

    fn names_a_relative_file(&self, command: &str, folder: &Path) -> bool {
        relative_words(command)
            .any(|word| folder.join(word).exists() || self.repo().join(word).exists())
    }
}

fn with_refused(mut place: Place, refused: Vec<String>) -> Place {
    place.refused_filters = refused;
    place
}

async fn configured(place: &Place, names: &str, in_task: bool) -> Result<Vec<Setting>> {
    let output = process::execute(
        place,
        argv!["config", "--show-scope", "--null", "--get-regexp", names],
        &[],
    )
    .await?;
    if output.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    let output = output.require_success()?;
    let text = String::from_utf8(output.stdout).map_err(|error| {
        Error::MalformedOutput(format!("a git program setting was not UTF-8: {error}"))
    })?;
    let fields = text.split('\0').collect::<Vec<_>>();
    Ok(fields
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[scope, entry]| {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            Setting {
                key: key.to_owned(),
                value: value.to_owned(),
                of_task: in_task && *scope == "worktree",
            }
        })
        .collect())
}

fn plain(value: &str) -> String {
    let value = if cfg!(windows) {
        value.replace('\\', "/")
    } else {
        value.replace('\\', "")
    }
    .replace(['\'', '"'], "");
    if cfg!(any(windows, target_os = "macos")) {
        value.to_lowercase()
    } else {
        value
    }
}

pub(crate) fn started_in(project: &str, command: &str) -> String {
    format!("cd {project} || exit 1\n{command}")
}

fn started_as_project(project: &str, command: &str) -> String {
    started_in(
        project,
        &format!("GIT_WORK_TREE={project}\nexport GIT_WORK_TREE\n{command}"),
    )
}

fn relative_words(command: &str) -> impl Iterator<Item = &str> {
    command
        .split(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"' | ';' | '&' | '|' | '='))
        .filter(|word| !word.is_empty() && !Path::new(word).has_root())
}

fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

pub(crate) fn quoted(path: &Path) -> String {
    format!("'{}'", shown(path).replace('\'', r"'\''"))
}

pub(crate) fn linked_git_dir(folder: &Path) -> Result<Option<PathBuf>> {
    git_dir_at(folder, std::fs::symlink_metadata(folder.join(".git")))
}

fn git_dir_at(
    folder: &Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<Option<PathBuf>> {
    let link = folder.join(".git");
    let kind = match metadata {
        Ok(metadata) => metadata.file_type(),
        Err(error) if is_missing(&error) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if kind.is_dir() {
        return Ok(Some(link));
    }
    if !kind.is_file() {
        return Ok(None);
    }
    let text = read_pointer(&link)?;
    Ok(text
        .as_deref()
        .and_then(|text| text.strip_prefix("gitdir: "))
        .map(|target| resolve_git_path(folder, target)))
}

fn own_git_dir(repo: &Path, folder: &Path) -> Result<Option<PathBuf>> {
    let Some(common) = common_git_dir(repo)? else {
        return Err(Error::NotARepository(repo.to_path_buf()));
    };
    let Some(target) = linked_git_dir(folder)? else {
        return Ok(None);
    };
    let Ok(target) = target.canonicalize() else {
        return Ok(None);
    };
    let Some(name) = target.file_name() else {
        return Ok(None);
    };
    let git_dir = common.join("worktrees").join(name);
    let points_to = |file: &str, expected: &Path| {
        Ok::<bool, Error>(read_pointer(&git_dir.join(file))?.is_some_and(|text| {
            comparable_path(&resolve_git_path(&git_dir, &text)) == comparable_path(expected)
        }))
    };
    let own = comparable_path(&git_dir) == target
        && points_to("commondir", &common)?
        && points_to("gitdir", &folder.join(".git"))?;
    Ok(own.then_some(git_dir))
}

fn common_git_dir(repo: &Path) -> Result<Option<PathBuf>> {
    let repo = std::path::absolute(repo)?;
    let Some(git_dir) = git_dir_at(&repo, std::fs::metadata(repo.join(".git")))? else {
        return Ok(None);
    };
    Ok(Some(match read_pointer(&git_dir.join("commondir"))? {
        Some(common) => comparable_path(&resolve_git_path(&git_dir, &common)),
        None => git_dir,
    }))
}

fn read_pointer(path: &Path) -> Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8(bytes)
            .ok()
            .map(|text| text.trim_end_matches(['\n', '\r']).to_owned())),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Git, Setting};

    #[test]
    fn a_sign_in_helper_command_starts_in_the_project_folder() {
        let git = Git::new("/work/project", "/data/worktrees");
        let configured = [
            ("credential.helper", "store"),
            ("credential.https://example.test.helper", "!sh tools/helper"),
        ]
        .map(|(key, value)| Setting {
            key: key.to_owned(),
            value: value.to_owned(),
            of_task: false,
        });

        let settings = git
            .project_folder_settings(&configured, Path::new("/data/worktrees/task"))
            .expect("settings");

        let settings = settings
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            settings,
            [
                ("credential.helper", ""),
                ("credential.helper", "store"),
                (
                    "credential.https://example.test.helper",
                    "!cd '/work/project' || exit 1\nGIT_WORK_TREE='/work/project'\nexport GIT_WORK_TREE\nsh tools/helper"
                ),
            ]
        );
        assert_eq!(
            git.project_folder_settings(&configured[..1], Path::new("/data/worktrees/task"))
                .expect("settings"),
            []
        );
    }

    #[test]
    fn a_program_in_a_task_folder_is_recognised_however_it_is_written() {
        let home = std::env::home_dir().expect("home");
        let git = Git::new("/work/project", home.join("crew data/worktrees"));
        let full = super::shown(&home);

        for inside in [
            format!("{full}/crew data/worktrees/task/hooks"),
            format!("sh '{full}/crew data/worktrees/task/tool' %f"),
            format!("!\"{full}/crew data/worktrees/task/tool\""),
            "~/crew data/worktrees/task/hooks".to_owned(),
            "sh \"$HOME/crew data/worktrees/task/tool\"".to_owned(),
            "sh \"${HOME}/crew data\"/worktrees/task/tool".to_owned(),
        ] {
            assert!(git.names_a_task_folder(&inside), "{inside}");
        }
        assert!(!Git::new("/work/project", "").names_a_task_folder("sh /work/project/tool"));
        for outside in [
            "",
            "true",
            "/dev/null",
            ".husky/_",
            "git-lfs clean -- %f",
            "~/crew data/hooks",
            "~/crew data/worktrees-tools/hooks",
        ] {
            assert!(!git.names_a_task_folder(outside), "{outside}");
        }
    }
}

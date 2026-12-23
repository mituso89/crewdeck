use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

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
const PROGRAM_SETTINGS: &str = r"^(filter\..*\.(clean|smudge|process)|hook\..*\.(command|event)|credential\.(.*\.)?helper|core\.sshcommand)$";
const PROJECT_PROGRAM_SETTINGS: &str = r"^(core\.(hookspath|fsmonitor|sshcommand)|filter\..*\.(clean|smudge|process)|hook\..*\.command|credential\.(.*\.)?helper)$";
const STARTS_NOTHING: [&str; 5] = [
    "check-ref-format",
    "config",
    "for-each-ref",
    "rev-parse",
    "show-ref",
];

type Settings = Vec<(String, String)>;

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
        process::execute(&place, args, environment).await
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
        let mut settings = self.program_settings(&place, self.repo()).await?;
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
            let settings = self.task_settings(&place, &folder).await?;
            return Ok((place.with_settings(settings), args));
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
        let settings = match folder {
            Some(folder) => {
                self.task_settings(&self.linked_place(&folder)?, &folder)
                    .await?
            }
            None => self.task_settings(&place, dir).await?,
        };
        Ok((place.with_settings(settings), args))
    }

    fn crew_folder(&self, dir: &Path) -> Option<PathBuf> {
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
        for (key, value) in configured(place, PROJECT_PROGRAM_SETTINGS).await? {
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

    async fn task_settings(&self, place: &Place, folder: &Path) -> Result<Settings> {
        let mut settings = self.program_settings(place, folder).await?;
        settings
            .extend(TASK_FOLDER_SETTINGS.map(|(name, value)| (name.to_owned(), value.to_owned())));
        Ok(settings)
    }

    async fn program_settings(&self, place: &Place, folder: &Path) -> Result<Settings> {
        let configured = configured(place, PROGRAM_SETTINGS).await?;
        self.project_folder_settings(&configured, folder)
    }

    fn project_folder_settings(
        &self,
        configured: &[(String, String)],
        folder: &Path,
    ) -> Result<Settings> {
        let mut settings = Settings::new();
        let mut helpers = Settings::new();
        let project = quoted(self.repo());
        for (key, value) in configured {
            let (section, last) = (
                key.split('.').next().unwrap_or_default(),
                key.rsplit('.').next().unwrap_or_default(),
            );
            let owned = |value: String| (key.clone(), value);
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
                    Some(command) => format!("!{}", started_in(&project, command)),
                    None => value.clone(),
                })),
                (_, "sshcommand") if self.names_a_relative_file(value, folder) => {
                    settings.push(owned(started_in(&project, value)));
                }
                ("filter", _) if !value.trim().is_empty() => {
                    let mut project = quoted(self.repo());
                    if last != "process" {
                        project = project.replace('%', "%%");
                    }
                    settings.push(owned(started_in(&project, value)));
                    if self.lost_outside(value, folder) {
                        let name = &key[..key.len() - last.len()];
                        settings.push((format!("{name}required"), "true".to_owned()));
                    }
                }
                _ => {}
            }
        }
        if helpers.iter().any(|(_, value)| value.starts_with('!')) {
            settings.push(("credential.helper".to_owned(), String::new()));
            settings.append(&mut helpers);
        }
        Ok(settings)
    }

    fn names_a_relative_file(&self, command: &str, folder: &Path) -> bool {
        relative_words(command)
            .any(|word| folder.join(word).exists() || self.repo().join(word).exists())
    }

    fn lost_outside(&self, command: &str, folder: &Path) -> bool {
        relative_words(command)
            .any(|word| folder.join(word).exists() && !self.repo().join(word).exists())
    }
}

async fn configured(place: &Place, names: &str) -> Result<Settings> {
    let output =
        process::execute(place, argv!["config", "--null", "--get-regexp", names], &[]).await?;
    if output.status.code() == Some(1) {
        return Ok(Settings::new());
    }
    let output = output.require_success()?;
    let text = String::from_utf8(output.stdout).map_err(|error| {
        Error::MalformedOutput(format!("a git program setting was not UTF-8: {error}"))
    })?;
    Ok(text
        .split('\0')
        .filter_map(|entry| entry.split_once('\n'))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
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

fn started_in(project: &str, command: &str) -> String {
    format!("cd {project} || exit 1\n{command}")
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

fn quoted(path: &Path) -> String {
    format!("'{}'", shown(path).replace('\'', r"'\''"))
}

pub(crate) fn linked_git_dir(folder: &Path) -> Result<Option<PathBuf>> {
    let link = folder.join(".git");
    let kind = match std::fs::symlink_metadata(&link) {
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
    let Some(git_dir) = linked_git_dir(&repo)? else {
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

    use super::Git;

    #[test]
    fn a_sign_in_helper_command_starts_in_the_project_folder() {
        let git = Git::new("/work/project", "/data/worktrees");
        let configured = [
            ("credential.helper", "store"),
            ("credential.https://example.test.helper", "!sh tools/helper"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));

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
                    "!cd '/work/project' || exit 1\nsh tools/helper"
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

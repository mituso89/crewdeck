use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::fetches::RunningFetch;
use crate::filters::Driver;
use crate::process::{self, Executed, Place, argv};
use crate::settings::{
    has_partial_clone, is_harmless, is_include, names_a_program, remedy, shown_name,
};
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
    pub(crate) file: String,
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
        if place.is_offline()
            && !output.status.success()
            && let Some(detail) = output.missing_data()
        {
            return Err(Error::GitDataMissing { detail });
        }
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
        let configured = self.accepted(&place, &folder).await?;
        let mut settings = self.task_settings(&configured, &folder).await?.0;
        for driver in self.drivers(&configured).await? {
            settings.extend(driver.switched_off());
            settings.push((
                format!("filter.{}.required", driver.name),
                "false".to_owned(),
            ));
        }
        process::execute(&place.with_settings(settings).offline(), args, &[])
            .await?
            .require_success()
    }

    pub(crate) async fn refused_drivers(&self, dir: &Path) -> Result<Vec<String>> {
        let configured = match self.crew_folder(dir) {
            Some(folder) if dir != self.repo() => {
                self.accepted(&self.linked_place(&folder)?, &folder).await?
            }
            _ => configured(&Place::trusted(dir), false).await?,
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
        let limit = Some(process::NETWORK_TIMEOUT);
        process::run_network(&self.project_place(self.repo()).await?, args, limit).await
    }

    pub async fn require_origin(&self) -> Result<()> {
        self.run(self.repo(), argv!["remote", "get-url", "origin"])
            .await?;
        Ok(())
    }

    pub async fn push_branch(&self, branch: &str) -> Result<()> {
        let args = argv!["push", "--set-upstream", "origin", branch.to_owned()];
        process::run_network(&self.project_place(self.repo()).await?, args, None).await?;
        Ok(())
    }

    pub async fn project_environment(&self) -> Result<Vec<(String, OsString)>> {
        Ok(self.project_place(self.repo()).await?.into_environment())
    }

    pub(crate) async fn fetch_missing_files_of(&self, commits: &[&str]) -> Result<()> {
        if !has_partial_clone(&configured(&Place::trusted(self.repo()), false).await?) {
            return Ok(());
        }
        let fetch = RunningFetch::start(self.worktrees())?;
        for commit in commits {
            let args = argv![
                "diff",
                "--shortstat",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "HEAD",
                (*commit).to_owned(),
                "--",
            ];
            let place = self.project_place(self.repo()).await?.ended_as_a_group();
            let limit = Some(process::MISSING_FILES_TIMEOUT);
            tokio::select! {
                biased;
                () = fetch.stopped() => return Err(Error::MissingFilesStopped),
                fetched = process::run_network(&place, args, limit) => fetched,
            }
            .map_err(|error| match error {
                Error::NetworkTimeout { seconds, .. } => Error::MissingFilesTimeout {
                    minutes: seconds / 60,
                },
                error => error,
            })?;
        }
        Ok(())
    }

    pub(crate) async fn add_with_project_hooks(&self, args: Vec<OsString>) -> Result<Executed> {
        let place = Place::trusted(self.repo());
        let hooks = process::execute(&place, argv!["rev-parse", "--git-path", "hooks"], &[])
            .await?
            .require_success()?;
        let hooks = resolve_git_path(self.repo(), &crate::stdout_line(hooks)?);
        let configured = configured(&place, false).await?;
        let mut settings = self.project_folder_settings(&configured, self.repo())?;
        settings.retain(|(key, _)| !key.starts_with("hook."));
        settings.push(("core.hooksPath".to_owned(), shown(&hooks)));
        settings.push(("core.fsmonitor".to_owned(), "false".to_owned()));
        settings.extend(self.project_settings(&configured)?);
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
            let configured = self.accepted(&place, &folder).await?;
            let (settings, refused) = self.task_settings(&configured, &folder).await?;
            let place = place.with_settings(settings).offline();
            return Ok((with_refused(place, refused), args));
        }
        if command == "merge" || command == "status" {
            let place = Place::trusted(dir);
            let configured = configured(&place, false).await?;
            let mut settings = self.project_settings(&configured)?;
            let mut refused = Vec::new();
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
                Place::trusted(dir).offline()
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
                let configured = self.accepted(&self.linked_place(&folder)?, &folder).await?;
                self.task_settings(&configured, &folder).await?
            }
            None => {
                self.task_settings(&configured(&place, false).await?, dir)
                    .await?
            }
        };
        let place = place.with_settings(settings).offline();
        Ok((with_refused(place, refused), args))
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
        let settings = self.project_settings(&configured(&place, false).await?)?;
        Ok(if settings.is_empty() {
            place
        } else {
            place.with_settings(settings)
        })
    }

    fn project_settings(&self, configured: &[Setting]) -> Result<Settings> {
        let mut settings = Settings::new();
        for Setting { key, value, .. } in configured {
            let named = !is_harmless(key)
                && (self.names_a_task_folder(value)
                    || key.starts_with("url.") && self.names_a_task_folder(key));
            if !named {
                continue;
            }
            let key = key.clone();
            settings.push(match key.as_str() {
                "core.hookspath" => (key, NO_HOOKS.to_owned()),
                "core.fsmonitor" => (key, "false".to_owned()),
                _ if key.starts_with("hook.") => (
                    format!(
                        "{}.enabled",
                        key.rsplit_once('.').map_or("hook", |(name, _)| name)
                    ),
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

    async fn accepted(&self, place: &Place, folder: &Path) -> Result<Vec<Setting>> {
        let configured = configured(place, true).await?;
        let unknown = configured
            .iter()
            .filter(|setting| {
                setting.of_task
                    && !is_harmless(&setting.key)
                    && !is_include(&setting.key)
                    && !names_a_program(&setting.key)
                    && !TASK_FOLDER_SETTINGS
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case(&setting.key))
            })
            .collect::<Vec<_>>();
        if unknown.is_empty() {
            return Ok(configured);
        }
        let project = self::configured(&Place::trusted(self.repo()), false).await?;
        let own = unknown.iter().find(|setting| {
            !project
                .iter()
                .any(|known| known.key == setting.key && known.value == setting.value)
        });
        match own {
            Some(setting) => {
                let own_file = place.git_dir().join("config.worktree");
                Err(Error::TaskSettingRefused {
                    setting: shown_name(&setting.key),
                    path: folder.to_path_buf(),
                    remedy: remedy(setting, folder, &own_file),
                })
            }
            None => Ok(configured),
        }
    }

    async fn task_settings(
        &self,
        configured: &[Setting],
        folder: &Path,
    ) -> Result<(Settings, Vec<String>)> {
        let mut settings = self.project_folder_settings(configured, folder)?;
        let mut refused = Vec::new();
        for driver in self.drivers(configured).await? {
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
        let mut askpass_of_task = false;
        let project = quoted(self.repo());
        for Setting {
            key,
            value,
            of_task,
            ..
        } in configured
            .iter()
            .filter(|setting| names_a_program(&setting.key))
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
                askpass_of_task |= last == "askpass";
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
                (_, "askpass") => settings.push(owned(value.clone())),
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
        if askpass_of_task && !settings.iter().any(|(key, _)| key == "core.askpass") {
            let own = std::env::var("SSH_ASKPASS").unwrap_or_default();
            settings.push(("core.askpass".to_owned(), own));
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

async fn configured(place: &Place, in_task: bool) -> Result<Vec<Setting>> {
    let output = process::execute(
        place,
        argv![
            "config",
            "--list",
            "--show-scope",
            "--show-origin",
            "--null"
        ],
        &[],
    )
    .await?
    .require_success()?;
    let fields = output.stdout.split(|byte| *byte == 0).collect::<Vec<_>>();
    fields
        .as_chunks::<3>()
        .0
        .iter()
        .map(|[scope, origin, entry]| {
            let text = String::from_utf8_lossy(entry);
            let (key, value) = text.split_once('\n').unwrap_or((&text, ""));
            let of_task = in_task && *scope == b"worktree";
            if (of_task || names_a_program(key)) && std::str::from_utf8(entry).is_err() {
                return Err(Error::MalformedOutput(format!(
                    "the git setting `{key}` was not UTF-8"
                )));
            }
            Ok(Setting {
                key: key.to_owned(),
                value: value.to_owned(),
                of_task,
                file: String::from_utf8_lossy(origin.strip_prefix(b"file:").unwrap_or(origin))
                    .into_owned(),
            })
        })
        .collect()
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
    if std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
        return Ok(None);
    }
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
            file: String::new(),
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

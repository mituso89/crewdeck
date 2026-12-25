use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use crate::checked::CheckedSettings;
use crate::fetches::RunningFetch;
use crate::filters::{Driver, FilterSettings};
use crate::process::{self, Executed, HeldFolder, Place, argv};
use crate::settings::{
    has_partial_clone, is_branch_note, is_harmless, is_include, names_a_program, remedy, shown_name,
};
use crate::{Error, Git, Result, comparable_path, resolve_git_path};

const MAX_OWN_PROGRAMS: usize = 256;
const NO_HOOKS: &str = "/dev/null";
const TASK_FOLDER_SETTINGS: [(&str, &str); 9] = [
    ("core.hooksPath", NO_HOOKS),
    ("core.fsmonitor", "false"),
    ("submodule.recurse", "false"),
    ("diff.submodule", "short"),
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
    ("merge.autoStash", "false"),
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

#[derive(Debug, Clone)]
pub(crate) struct Checkout {
    path: PathBuf,
    real_path: PathBuf,
    git_dir: PathBuf,
}

enum Folder {
    Project,
    Task,
    OtherCheckout,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Setting {
    pub(crate) entry: Vec<u8>,
    pub(crate) of_user: bool,
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) path: Option<String>,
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
        let place = self.verified_place(dir)?;
        let configured = self.accepted(&place, dir).await?;
        let mut settings = self.task_settings(&configured, dir).await?.settings;
        for driver in self.drivers(&configured).await? {
            settings.extend(driver.switched_off());
            settings.push((
                format!("filter.{}.required", driver.name),
                "false".to_owned(),
            ));
        }
        let place = self.with_checked_settings(place, &configured)?;
        process::execute(&place.with_settings(settings).offline(), args, &[])
            .await?
            .require_success()
    }

    pub(crate) async fn refused_drivers(&self, dir: &Path) -> Result<Vec<String>> {
        let configured = match self.folder(dir) {
            Folder::Project => configured(&Place::trusted(self.repo()), false).await?,
            Folder::Task => self.accepted(&self.verified_place(dir)?, dir).await?,
            Folder::OtherCheckout => {
                self.accepted_in_checkout(&self.verified_place(dir)?, dir)
                    .await?
            }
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
        self.fetch_missing_files_between("HEAD", commits).await
    }

    pub(crate) async fn fetch_missing_rules_of(&self, commits: &[&str]) -> Result<()> {
        if !has_partial_clone(&configured(&Place::trusted(self.repo()), false).await?) {
            return Ok(());
        }
        let no_files = argv!["hash-object", "-t", "tree", "--stdin"];
        let no_files = crate::stdout_line(self.run(self.repo(), no_files).await?)?;
        self.fetch_differences(&no_files, commits, &[":(glob)**/.gitattributes"])
            .await
    }

    pub(crate) async fn fetch_if_possible(&self, commit: &str) -> Result<Option<Error>> {
        match self.fetch_missing_files_of(&[commit]).await {
            Err(error @ (Error::MissingFilesStopped | Error::MissingFilesTimeout { .. })) => {
                Err(error)
            }
            fetched => Ok(fetched.err()),
        }
    }

    pub(crate) async fn fetch_missing_files_between(
        &self,
        start: &str,
        commits: &[&str],
    ) -> Result<()> {
        self.fetch_differences(start, commits, &[]).await
    }

    async fn fetch_differences(&self, start: &str, commits: &[&str], files: &[&str]) -> Result<()> {
        let Some(fetch) = self.stoppable_fetch().await? else {
            return Ok(());
        };
        for commit in commits {
            let mut args = argv![
                "diff",
                "--shortstat",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                start.to_owned(),
                (*commit).to_owned(),
                "--",
            ];
            args.extend(files.iter().map(OsString::from));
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

    pub(crate) async fn stoppable_fetch(&self) -> Result<Option<RunningFetch>> {
        if !has_partial_clone(&configured(&Place::trusted(self.repo()), false).await?) {
            return Ok(None);
        }
        RunningFetch::start(self.worktrees()).map(Some)
    }

    pub(crate) async fn add_with_project_hooks(
        &self,
        args: Vec<OsString>,
        fetch: Option<&RunningFetch>,
    ) -> Result<Executed> {
        let place = Place::trusted(self.repo());
        let hooks = self.project_hooks().await?;
        let configured = configured(&place, false).await?;
        let mut settings = self.project_folder_settings(&configured, self.repo())?;
        settings.retain(|(key, _)| !key.starts_with("hook."));
        settings.push(("core.hooksPath".to_owned(), shown(&hooks)));
        settings.push(("core.fsmonitor".to_owned(), "false".to_owned()));
        settings.extend(self.project_settings(&configured)?);
        let place = place.with_settings(settings);
        let Some(fetch) = fetch else {
            return process::execute(&place, args, &[]).await?.require_success();
        };
        let place = place.ended_as_a_group();
        tokio::select! {
            biased;
            () = fetch.stopped() => Err(Error::MissingFilesStopped),
            added = process::run_network(&place, args, None) => added,
        }
    }

    async fn project_hooks(&self) -> Result<PathBuf> {
        let place = Place::trusted(self.repo());
        let hooks = process::execute(&place, argv!["rev-parse", "--git-path", "hooks"], &[])
            .await?
            .require_success()?;
        Ok(resolve_git_path(self.repo(), &crate::stdout_line(hooks)?))
    }

    fn with_checked_settings(&self, place: Place, configured: &[Setting]) -> Result<Place> {
        let settings = CheckedSettings::write(self.worktrees(), &place.common_dir(), configured)?;
        Ok(place.with_checked_settings(settings))
    }

    async fn guard(&self, dir: &Path, mut args: Vec<OsString>) -> Result<(Place, Vec<OsString>)> {
        let command = args.first().cloned().unwrap_or_default();
        let folder = self.folder(dir);
        if command == "status" && !matches!(folder, Folder::Project) {
            args.insert(1, "--ignore-submodules=dirty".into());
        }
        if command == "merge" && !matches!(folder, Folder::Project) {
            args.insert(1, "--no-autostash".into());
        }
        if command == "merge" && matches!(folder, Folder::Task) {
            args.insert(1, "--no-verify-signatures".into());
        }
        match folder {
            Folder::Project => {}
            Folder::Task => {
                let place = self.verified_place(dir)?;
                let configured = self.accepted(&place, dir).await?;
                let settings = self.task_settings(&configured, dir).await?;
                let place = self.with_checked_settings(place, &configured)?;
                return Ok((place.with_filters(settings).offline(), args));
            }
            Folder::OtherCheckout => {
                let place = self.verified_place(dir)?;
                let configured = self.accepted_in_checkout(&place, dir).await?;
                let settings = self.checkout_settings(&configured, dir).await?;
                let place = self.with_checked_settings(place, &configured)?;
                return Ok((place.with_filters(settings).offline(), args));
            }
        }
        if command == "merge" || command == "status" {
            let place = Place::trusted(dir);
            let configured = configured(&place, false).await?;
            let mut refused = self.drivers(&configured).await?;
            refused.retain(Driver::is_refused);
            let mut filters = FilterSettings::of(refused)?;
            filters.settings.extend(self.project_settings(&configured)?);
            return Ok((place.with_filters(filters), args));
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
        let settings = match folder {
            Some(folder) => {
                let configured = self
                    .accepted(&self.verified_place(&folder)?, &folder)
                    .await?;
                self.task_settings(&configured, &folder).await?
            }
            None => {
                self.task_settings(&configured(&place, false).await?, dir)
                    .await?
            }
        };
        Ok((place.with_filters(settings).offline(), args))
    }

    fn folder(&self, dir: &Path) -> Folder {
        if dir == self.repo() {
            Folder::Project
        } else if self.task_path(dir).is_some() {
            Folder::Task
        } else {
            Folder::OtherCheckout
        }
    }

    pub(crate) fn task_path(&self, dir: &Path) -> Option<PathBuf> {
        let worktrees = comparable_path(self.worktrees());
        let rest = [self.worktrees(), &worktrees]
            .into_iter()
            .filter(|root| !root.as_os_str().is_empty())
            .find_map(|root| dir.strip_prefix(root).ok())?;
        (!rest.as_os_str().is_empty()).then(|| worktrees.join(rest))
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
        settings_naming(configured, |text| self.names_a_task_folder(text))
            .map_err(|setting| Error::ProgramInTaskFolder { setting })
    }

    async fn checkout_settings(
        &self,
        configured: &[Setting],
        folder: &Path,
    ) -> Result<FilterSettings> {
        let mut filters = self.task_settings(configured, folder).await?;
        let settings = &mut filters.settings;
        settings.retain(|(key, _)| key != "merge.verifySignatures");
        for Setting { key, value, .. } in configured {
            let of_project = match key.rsplit_once('.').unwrap_or_default().1 {
                "program" => is_relative_program(value),
                "allowedsignersfile" | "revocationfile" => is_relative(value),
                _ => false,
            };
            if key.starts_with("gpg.") && of_project {
                let path = resolve_git_path(self.repo(), value);
                settings.push((key.clone(), shown(&path)));
            }
        }
        settings.extend(self.project_settings(configured)?);
        let named = settings_naming(configured, |text| self.names_a_checkout(text, folder));
        settings.extend(named.map_err(|setting| Error::ProgramInCheckout {
            setting,
            path: folder.to_path_buf(),
        })?);
        Ok(filters)
    }

    fn names_a_checkout(&self, text: &str, folder: &Path) -> bool {
        let checkout = comparable_path(folder);
        let git_dir = common_git_dir(self.repo()).ok().flatten();
        let kept = std::iter::once(self.repo())
            .chain(git_dir.as_deref())
            .filter(|kept| comparable_path(kept).starts_with(&checkout))
            .collect::<Vec<_>>();
        let values = [plain_in_home(text), plain(text), home_everywhere(text)];
        let real = usable_path(checkout.clone());
        let named = [folder, &real].into_iter().any(|folder| {
            let named = plain(&shown(folder));
            values
                .iter()
                .flat_map(|value| value.match_indices(&named).map(|(at, _)| &value[at..]))
                .any(|text| {
                    is_in(text, folder)
                        && !kept.iter().any(|kept| {
                            is_in(text, kept) || is_in(text, &usable_path(comparable_path(kept)))
                        })
                })
        });
        named
            || named_paths(text)
                .iter()
                .map(|word| comparable_path(&self.repo().join(word)))
                .any(|path| {
                    path.starts_with(&checkout)
                        && !kept
                            .iter()
                            .any(|kept| path.starts_with(comparable_path(kept)))
                })
    }

    fn names_a_task_folder(&self, text: &str) -> bool {
        if self.worktrees().as_os_str().is_empty() {
            return false;
        }
        let values = [plain_in_home(text), plain(text), home_everywhere(text)];
        let named = [
            self.worktrees().to_path_buf(),
            usable_path(comparable_path(self.worktrees())),
        ]
        .iter()
        .any(|folder| {
            let folder = plain(&shown(folder));
            values.iter().any(|value| {
                value
                    .match_indices(&folder)
                    .any(|(at, _)| value[at + folder.len()..].starts_with('/'))
            })
        });
        named
            || named_paths(text).iter().any(|word| {
                self.crew_folder(&self.repo().join(word)).is_some()
                    || self.leads_to_another_task_folder(word)
            })
    }

    fn leads_to_another_task_folder(&self, word: &str) -> bool {
        let worktrees = comparable_path(self.worktrees());
        let mut path = worktrees.join("new task folder");
        for component in Path::new(word).components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    path.pop();
                }
                Component::Normal(name) => path.push(name),
                Component::RootDir | Component::Prefix(_) => return false,
            }
        }
        comparable_path(&path)
            .strip_prefix(&worktrees)
            .ok()
            .and_then(|rest| rest.components().next())
            .is_some_and(|name| worktrees.join(name).exists())
    }

    pub(crate) fn verified_place(&self, folder: &Path) -> Result<Place> {
        let checkout = self
            .checkout
            .as_ref()
            .filter(|checkout| checkout.path == folder);
        let replaced = || {
            let path = folder.to_path_buf();
            if checkout.is_none() && self.task_path(folder).is_some() {
                Error::GitLinkReplaced { path }
            } else {
                Error::CheckoutLinkReplaced { path }
            }
        };
        let real_path = checkout
            .map(|checkout| checkout.real_path.clone())
            .or_else(|| self.task_path(folder))
            .ok_or_else(replaced)?;
        let held = match HeldFolder::open(folder) {
            Ok(held) => held,
            Err(error) if is_missing(&error) => return Err(replaced()),
            Err(error) => return Err(error.into()),
        };
        if comparable_path(&held.path) != real_path {
            return Err(replaced());
        }
        let git_dir = match checkout {
            Some(checkout) => self
                .checkout_git_dir(&held.path)?
                .filter(|git_dir| *git_dir == checkout.git_dir),
            None => own_git_dir(self.repo(), &held.path)?,
        };
        let common = common_git_dir(self.repo())?.ok_or_else(replaced)?;
        Ok(Place::linked(
            held,
            git_dir.ok_or_else(replaced)?,
            usable_path(common),
        ))
    }

    fn checkout_git_dir(&self, folder: &Path) -> Result<Option<PathBuf>> {
        if let Some(git_dir) = own_git_dir(self.repo(), folder)? {
            return Ok(Some(git_dir));
        }
        let own = folder.join(".git");
        let is_folder = std::fs::symlink_metadata(&own).is_ok_and(|own| own.is_dir());
        Ok(common_git_dir(self.repo())?
            .filter(|common| is_folder && comparable_path(&own) == comparable_path(common))
            .map(usable_path))
    }

    fn is_project_folder(&self, recorded: &Path) -> Result<bool> {
        if recorded == comparable_path(self.repo()) {
            return Ok(true);
        }
        let own = git_dir_at(self.repo(), std::fs::metadata(self.repo().join(".git")))?;
        let is_git_data = |path: Option<PathBuf>| {
            path.is_some_and(|git_dir| comparable_path(&git_dir) == recorded)
        };
        Ok(is_git_data(own) && is_git_data(common_git_dir(self.repo())?))
    }

    pub(crate) async fn checked_out_at(
        &self,
        recorded: &Path,
        branch_ref: &str,
    ) -> Result<(Self, PathBuf)> {
        let replaced = || Error::CheckoutLinkReplaced {
            path: recorded.to_path_buf(),
        };
        let real_path = comparable_path(recorded);
        let mut there = self.clone();
        let path = if self.is_project_folder(&real_path)? {
            self.repo().to_path_buf()
        } else {
            let path = usable_path(real_path.clone());
            let git_dir = self.checkout_git_dir(&path)?.ok_or_else(replaced)?;
            there.checkout = Some(Checkout {
                path: path.clone(),
                real_path,
                git_dir,
            });
            path
        };
        match there.ensure_on_branch(&path, branch_ref).await {
            Err(Error::CheckoutLinkReplaced { .. }) => Err(replaced()),
            on_branch => on_branch.map(|()| (there, path)),
        }
    }

    pub(crate) async fn ensure_on_branch(&self, checkout: &Path, branch_ref: &str) -> Result<()> {
        let branch = self
            .execute(checkout, argv!["symbolic-ref", "--quiet", "HEAD"])
            .await?;
        if !branch.status.success() || crate::stdout_line(branch)? != branch_ref {
            return Err(Error::CheckoutLinkReplaced {
                path: checkout.to_path_buf(),
            });
        }
        Ok(())
    }

    async fn accepted(&self, place: &Place, folder: &Path) -> Result<Vec<Setting>> {
        let configured = configured(place, true).await?;
        let ignored = |key: &str| {
            names_a_program(key)
                || TASK_FOLDER_SETTINGS
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case(key))
        };
        match self.own_setting(&configured, ignored).await? {
            Some(setting) => Err(Error::TaskSettingRefused {
                setting: shown_name(&setting.key),
                path: folder.to_path_buf(),
                remedy: remedy(setting, folder, &place.git_dir().join("config.worktree")),
            }),
            None => Ok(configured),
        }
    }

    async fn accepted_in_checkout(&self, place: &Place, folder: &Path) -> Result<Vec<Setting>> {
        let configured = configured(place, true).await?;
        match self.own_setting(&configured, |_| false).await? {
            Some(setting) => Err(Error::CheckoutSettingRefused {
                setting: shown_name(&setting.key),
                path: folder.to_path_buf(),
                remedy: remedy(setting, folder, &place.git_dir().join("config.worktree")),
            }),
            None => Ok(configured),
        }
    }

    async fn own_setting<'a>(
        &self,
        configured: &'a [Setting],
        ignored: impl Fn(&str) -> bool,
    ) -> Result<Option<&'a Setting>> {
        let too_many = configured
            .iter()
            .filter(|setting| setting.of_task && names_a_program(&setting.key))
            .nth(MAX_OWN_PROGRAMS);
        if too_many.is_some() {
            return Ok(too_many);
        }
        let unknown = configured
            .iter()
            .filter(|setting| {
                setting.of_task
                    && !is_harmless(&setting.key)
                    && !is_include(&setting.key)
                    && !ignored(&setting.key)
            })
            .collect::<Vec<_>>();
        if unknown.is_empty() {
            return Ok(None);
        }
        let project = self::configured(&Place::trusted(self.repo()), false).await?;
        Ok(unknown.into_iter().find(|setting| {
            !project
                .iter()
                .any(|known| known.key == setting.key && known.value == setting.value)
        }))
    }

    async fn task_settings(&self, configured: &[Setting], folder: &Path) -> Result<FilterSettings> {
        let own = self.project_folder_settings(configured, folder)?;
        let mut filters = FilterSettings::of(self.drivers(configured).await?)?;
        filters.settings.extend(own);
        filters
            .settings
            .extend(TASK_FOLDER_SETTINGS.map(|(name, value)| (name.to_owned(), value.to_owned())));
        Ok(filters)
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

fn settings_naming(
    configured: &[Setting],
    names_a_folder: impl Fn(&str) -> bool,
) -> std::result::Result<Settings, String> {
    let mut settings = Settings::new();
    for Setting {
        key, value, path, ..
    } in configured
    {
        let named = !is_harmless(key)
            && !is_branch_note(key)
            && (names_a_folder(value)
                || path.as_deref().is_some_and(&names_a_folder)
                || key.starts_with("url.") && names_a_folder(key));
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
            _ => return Err(key),
        });
    }
    Ok(settings)
}

fn is_in(text: &str, folder: &Path) -> bool {
    text.strip_prefix(plain(&shown(folder)).as_str())
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn is_relative_program(value: &str) -> bool {
    is_relative(value) && (value.contains('/') || cfg!(windows) && value.contains('\\'))
}

fn is_relative(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('~') && !Path::new(value).has_root()
}

fn plain_in_home(value: &str) -> String {
    let value = plain(value);
    let Some(home) = std::env::home_dir() else {
        return value;
    };
    let home = plain(&shown(&home));
    let mut expanded = String::with_capacity(value.len());
    let mut rest = value.as_str();
    while let Some((before, after)) = rest.split_once('~') {
        expanded.push_str(before);
        rest = after;
        if expanded.chars().next_back().is_none_or(starts_a_path) {
            let end = rest.find(|ch| ch == '/' || ends_a_word(ch));
            let (user, after) = rest.split_at(end.unwrap_or(rest.len()));
            expanded.push_str(&home_of(user, &home));
            rest = after;
        } else {
            expanded.push('~');
        }
    }
    expanded.push_str(rest);
    for name in ["${HOME}", "$HOME"] {
        expanded = expanded.replace(&plain(name), &home);
    }
    expanded
}

fn home_everywhere(value: &str) -> String {
    let value = plain(value);
    let Some(home) = std::env::home_dir() else {
        return value;
    };
    let home = plain(&shown(&home));
    ["${HOME}", "$HOME", "~"]
        .iter()
        .fold(value, |value, name| value.replace(&plain(name), &home))
}

fn home_of(user: &str, home: &str) -> String {
    home.rsplit_once('/')
        .filter(|_| !user.is_empty())
        .map(|(homes, _)| format!("{homes}/{user}"))
        .filter(|other| Path::new(other).is_dir())
        .unwrap_or_else(|| home.to_owned())
}

fn ends_a_word(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '\'' | '"' | ';' | '&' | '|' | '=' | ':' | '(' | ')' | '!' | '`' | '<' | '>'
        )
}

fn starts_a_path(before: char) -> bool {
    !before.is_alphanumeric() && !matches!(before, '/' | '.' | '_' | '-' | '~')
}

fn upward_paths(word: &str) -> impl Iterator<Item = &str> {
    word.match_indices("../")
        .filter(|(at, _)| !word[..*at].ends_with(['/', '.']))
        .map(|(at, _)| &word[at..])
}

async fn resolved(place: &Place, key: &str, value: &str) -> Option<String> {
    let is_for_git = ["~", "%(", ":("]
        .iter()
        .any(|start| value.starts_with(start));
    if is_harmless(key) || !is_for_git {
        return None;
    }
    let asked = Place::trusted(place.dir())
        .with_settings(vec![("crewdeck.path".to_owned(), value.to_owned())]);
    let args = argv!["config", "--type=path", "--null", "--get", "crewdeck.path"];
    let output = process::execute(&asked, args, &[]).await.ok()?;
    let output = output.require_success().ok()?;
    let path = String::from_utf8(output.stdout).ok()?;
    Some(path.trim_end_matches('\0').to_owned())
}

pub(crate) async fn configured(place: &Place, in_task: bool) -> Result<Vec<Setting>> {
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
    let mut settings = fields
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
                entry: entry.to_vec(),
                of_user: matches!(*scope, b"system" | b"global"),
                key: key.to_owned(),
                value: value.to_owned(),
                path: None,
                of_task,
                file: String::from_utf8_lossy(origin.strip_prefix(b"file:").unwrap_or(origin))
                    .into_owned(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    for setting in settings.iter_mut().filter(|setting| !setting.of_task) {
        setting.path = resolved(place, &setting.key, &setting.value).await;
    }
    Ok(settings)
}

fn plain(value: &str) -> String {
    let value = if cfg!(windows) {
        with_drives(&value.replace('\\', "/"))
    } else {
        value.replace('\\', "")
    }
    .replace(['\'', '"'], "");
    let mut short = String::with_capacity(value.len());
    let mut rest = value.as_str();
    while let Some((before, after)) = rest.split_once('/') {
        short.push_str(before);
        short.push('/');
        rest = after.trim_start_matches('/');
        while let Some(after) = rest.strip_prefix("./") {
            rest = after.trim_start_matches('/');
        }
    }
    short.push_str(rest);
    if cfg!(any(windows, target_os = "macos")) {
        short.to_lowercase()
    } else {
        short
    }
}

fn with_drives(value: &str) -> String {
    let mut named = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('/') {
        let (before, path) = rest.split_at(at);
        named.push_str(before);
        let path = path.strip_prefix("/cygdrive").unwrap_or(path);
        let drive = path
            .strip_prefix('/')
            .and_then(|path| path.split_once('/'))
            .map(|(drive, _)| drive)
            .filter(|drive| drive.len() == 1 && drive.chars().all(|ch| ch.is_ascii_alphabetic()));
        match drive {
            Some(drive)
                if named
                    .chars()
                    .next_back()
                    .is_none_or(|ch| ch != ':' && ends_a_word(ch)) =>
            {
                named.push_str(drive);
                named.push(':');
                rest = &path[2..];
            }
            _ => {
                named.push('/');
                rest = &path[1..];
            }
        }
    }
    named + rest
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

fn named_paths(value: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut quote = None;
    let mut letters = value.chars();
    while let Some(ch) = letters.next() {
        let word = words.last_mut();
        match (ch, quote) {
            (_, Some(open)) if ch == open => quote = None,
            ('\'' | '"', None) => quote = Some(ch),
            (_, None) if ch != ':' && ends_a_word(ch) => words.push(String::new()),
            ('\\', None | Some('"')) if !cfg!(windows) => {
                if let Some((word, next)) = word.zip(letters.next()) {
                    word.push(next);
                }
            }
            _ => {
                if let Some(word) = word {
                    word.push(ch);
                }
            }
        }
    }
    words.push(value.to_owned());
    let mut paths = words
        .iter()
        .filter(|word| !word.is_empty())
        .flat_map(|word| [plain_in_home(word), plain(word)])
        .collect::<Vec<_>>();
    let inner = plain_in_home(value);
    paths.extend(
        inner
            .split(|ch: char| ch != ':' && ends_a_word(ch))
            .flat_map(|word| std::iter::once(word).chain(word.split("::").skip(1)))
            .filter(|word| !word.is_empty())
            .map(str::to_owned),
    );
    let everywhere = home_everywhere(value);
    paths.extend(everywhere.split_whitespace().map(str::to_owned));
    paths.extend(relative_words(&everywhere).map(str::to_owned));
    paths.push(everywhere);
    let upward = paths
        .iter()
        .flat_map(|path| upward_paths(path))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    paths.extend(upward);
    paths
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
        Some(common) => usable_path(comparable_path(&resolve_git_path(&git_dir, &common))),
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

fn usable_path(path: PathBuf) -> PathBuf {
    let plain = path
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .filter(|path| cfg!(windows) && path.as_bytes().get(1) == Some(&b':'));
    plain.map(PathBuf::from).unwrap_or(path)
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

    use super::{Git, Setting, named_paths, plain, plain_in_home, shown, with_drives};
    #[cfg(unix)]
    use crate::process::{self, argv};

    #[test]
    fn a_home_folder_is_only_put_in_where_a_word_starts() {
        let home = plain(&shown(&std::env::home_dir().expect("home folder")));
        let own = home.rsplit('/').next().expect("name");
        for (value, expected) in [
            ("~/tools", format!("{home}/tools")),
            ("sh ~/tools", format!("sh {home}/tools")),
            ("!~/tools", format!("!{home}/tools")),
            ("`~/tools`", format!("`{home}/tools`")),
            ("sh <~/tools", format!("sh <{home}/tools")),
            (&format!("~{own}/tools"), format!("{home}/tools")),
            ("~no-such-user/tools", format!("{home}/tools")),
            ("/data/short~1/tools", "/data/short~1/tools".to_owned()),
            ("/data~/tools~", "/data~/tools~".to_owned()),
        ] {
            assert_eq!(plain_in_home(value), expected, "{value}");
        }
    }

    #[test]
    fn a_folder_in_a_setting_is_compared_in_one_form() {
        for (value, expected) in [
            ("/data//tools/./own", "/data/tools/own"),
            ("'/data/a b'/tools", "/data/a b/tools"),
        ] {
            assert_eq!(plain(value), expected, "{value}");
        }
        let command = "sh -c '/data/a b/../tools' --file=\"$1\"/own";
        let paths = named_paths(command);
        assert!(
            paths.contains(&"/data/a b/../tools".to_owned()),
            "{paths:?}"
        );
        assert!(paths.contains(&"$1/own".to_owned()), "{paths:?}");
        for command in ["!../a b/tools", "own::../a b/tools", "sh -f'../a b/tools'"] {
            let paths = named_paths(command);
            assert!(
                paths.contains(&"../a b/tools".to_owned()),
                "{command}: {paths:?}"
            );
        }
        for (value, expected) in [
            ("/c/data/tools", "c:/data/tools"),
            ("sh /cygdrive/c/data", "sh c:/data"),
            ("C:/x/data", "C:/x/data"),
            ("/usr/c/data", "/usr/c/data"),
        ] {
            assert_eq!(with_drives(value), expected, "{value}");
        }
    }

    #[test]
    fn a_sign_in_helper_command_starts_in_the_project_folder() {
        let git = Git::new("/work/project", "/data/worktrees");
        let configured = [
            ("credential.helper", "store"),
            ("credential.https://example.test.helper", "!sh tools/helper"),
        ]
        .map(|(key, value)| Setting {
            key: key.to_owned(),
            path: None,
            value: value.to_owned(),
            of_task: false,
            file: String::new(),
            ..Setting::default()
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
        let full = shown(&home);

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

    #[cfg(unix)]
    fn git_in(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .args(["-c", "user.name=x", "-c", "user.email=x@example.test"])
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "{args:?}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_verified_folder_keeps_its_own_git_data_when_it_is_replaced() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        for case in ["shared data", "link file", "folder"] {
            if case == "folder" && !cfg!(target_os = "linux") {
                continue;
            }
            let temp = tempfile::tempdir().expect("folder");
            let root = temp.path().canonicalize().expect("path");
            let (repo, foreign) = (root.join("project"), root.join("foreign"));
            for repo in [&repo, &foreign] {
                std::fs::create_dir(repo).expect("repository");
                git_in(repo, &["init", "-q", "-b", "main"]);
                std::fs::write(repo.join("work.txt"), "start\n").expect("file");
                git_in(repo, &["add", "work.txt"]);
                git_in(repo, &["commit", "-q", "-m", "start"]);
            }
            let ran = root.join("ran");
            let own = root.join("own");
            let script = format!("#!/bin/sh\necho ran >> '{}'\n", ran.display());
            std::fs::write(&own, script).expect("program");
            std::fs::set_permissions(&own, PermissionsExt::from_mode(0o755)).expect("mode");
            let own = own.to_str().expect("text");
            git_in(&foreign, &["config", "core.fsmonitor", own]);
            std::fs::write(foreign.join("work.txt"), "foreign\n").expect("file");
            let folder = root.join("worktrees/task");
            let path = folder.to_str().expect("text");
            git_in(&repo, &["worktree", "add", "-q", "-b", "task", path]);
            std::fs::write(folder.join("note.txt"), "mine\n").expect("file");
            let git = Git::new(&repo, root.join("worktrees"));

            let place = git.verified_place(&folder).expect("verified");
            match case {
                "shared data" => {
                    let shared = repo.join(".git/worktrees/task/commondir");
                    std::fs::write(shared, foreign.join(".git").to_str().expect("text"))
                        .expect("pointer");
                }
                "link file" => {
                    std::fs::remove_file(folder.join(".git")).expect("link");
                    symlink(foreign.join(".git"), folder.join(".git")).expect("link");
                }
                _ => {
                    std::fs::rename(&folder, root.join("moved")).expect("move");
                    symlink(&foreign, &folder).expect("link");
                }
            }
            let status = argv!["status", "--porcelain"];
            let status = process::execute(&place, status, &[]).await.expect("status");

            assert!(!ran.exists(), "{case}");
            assert!(status.status.success(), "{case}");
            let text = String::from_utf8(status.stdout).expect("text");
            assert!(text.ends_with("?? note.txt\n"), "{case}: {text}");
            assert!(!text.contains(" M "), "{case}: {text}");
            assert!(git.verified_place(&folder).is_err(), "{case}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_merge_in_another_checkout_never_replaces_an_unsaved_edit() {
        for (key, value) in [
            ("merge.autoStash", "true"),
            ("branch.main.mergeOptions", "--autostash"),
        ] {
            let temp = tempfile::tempdir().expect("folder");
            let root = temp.path().canonicalize().expect("path");
            let repo = root.join("project");
            std::fs::create_dir(&repo).expect("repository");
            let ran = root.join("ran");
            let program = format!("touch '{}'; false", ran.display());
            git_in(&repo, &["init", "-q", "-b", "main"]);
            std::fs::write(repo.join(".gitattributes"), "*.txt merge=own\n").expect("file");
            std::fs::write(repo.join("work.txt"), "start\n").expect("file");
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-q", "-m", "start"]);
            git_in(&repo, &["switch", "-q", "-c", "next"]);
            std::fs::write(repo.join("work.txt"), "next\n").expect("file");
            git_in(&repo, &["commit", "-q", "-a", "-m", "next"]);
            let folder = root.join("checkout");
            let path = folder.to_str().expect("text");
            git_in(&repo, &["worktree", "add", "-q", path, "main"]);
            git_in(&repo, &["config", "merge.own.driver", &program]);
            git_in(&repo, &["config", key, value]);
            let git = Git::new(&repo, root.join("worktrees"));
            let (there, checkout) = git
                .checked_out_at(&folder, "refs/heads/main")
                .await
                .expect("checked out");
            std::fs::write(folder.join("work.txt"), "edit\n").expect("file");

            let merged = there
                .run(&checkout, argv!["merge", "--ff-only", "next"])
                .await;

            assert!(merged.is_err(), "{key}");
            assert!(!ran.exists(), "{key}");
            let kept = std::fs::read_to_string(folder.join("work.txt")).expect("file");
            assert_eq!(kept, "edit\n", "{key}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn work_beside_a_submodule_is_not_saved_and_runs_nothing() {
        let temp = tempfile::tempdir().expect("folder");
        let root = temp.path().canonicalize().expect("path");
        let repo = root.join("project");
        std::fs::create_dir(&repo).expect("repository");
        git_in(&repo, &["init", "-q", "-b", "main"]);
        git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
        let folder = root.join("worktrees/task");
        let path = folder.to_str().expect("text");
        git_in(&repo, &["worktree", "add", "-q", "-b", "task", path]);
        let nested = folder.join("nested");
        std::fs::create_dir(&nested).expect("nested");
        git_in(&nested, &["init", "-q", "-b", "main"]);
        std::fs::write(nested.join("file.txt"), "one\n").expect("file");
        std::fs::write(nested.join(".gitattributes"), "*.txt filter=own\n").expect("file");
        git_in(&nested, &["add", "-A"]);
        git_in(&nested, &["commit", "-q", "-m", "nested"]);
        let ran = root.join("ran");
        let program = format!("echo ran >> '{}'; cat", ran.display());
        git_in(&nested, &["config", "filter.own.clean", &program]);
        git_in(&folder, &["add", "-A"]);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(nested.join("file.txt"), "two\n").expect("file");
        let _ = std::fs::remove_file(&ran);
        let git = Git::new(&repo, root.join("worktrees"));
        let worktree = crate::TaskWorktree {
            task_id: crewdeck_types::TaskId::new(),
            path: folder,
            branch: "task".to_owned(),
            base: "main".to_owned(),
        };

        let saved = git.snapshot(&worktree, "main").await;

        assert!(
            matches!(saved, Err(crate::Error::SubmodulesUnsupported { .. })),
            "{saved:?}"
        );
        assert!(!ran.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_checkout_that_changed_after_its_check_is_refused() {
        use std::os::unix::fs::symlink;

        for case in ["nothing", "folder", "link file", "branch"] {
            let temp = tempfile::tempdir().expect("folder");
            let root = temp.path().canonicalize().expect("path");
            let repo = root.join("project");
            std::fs::create_dir(&repo).expect("repository");
            git_in(&repo, &["init", "-q", "-b", "main"]);
            git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
            git_in(&repo, &["switch", "-q", "-c", "elsewhere"]);
            let folder = root.join("checkout");
            let path = folder.to_str().expect("text");
            git_in(&repo, &["worktree", "add", "-q", path, "main"]);
            let git = Git::new(&repo, root.join("worktrees"));

            let (there, checkout) = git
                .checked_out_at(&folder, "refs/heads/main")
                .await
                .expect("checked out");
            match case {
                "nothing" => {}
                "folder" => {
                    std::fs::rename(&folder, root.join("moved")).expect("move");
                    symlink(&repo, &folder).expect("link");
                }
                "link file" => {
                    std::fs::remove_file(folder.join(".git")).expect("link");
                    symlink(repo.join(".git"), folder.join(".git")).expect("link");
                }
                _ => git_in(&folder, &["switch", "-q", "-c", "another"]),
            }
            let on_branch = there.ensure_on_branch(&checkout, "refs/heads/main").await;

            assert_eq!(on_branch.is_ok(), case == "nothing", "{case}");
            if case != "branch" {
                let status = there.execute(&checkout, argv!["status"]).await;
                assert_eq!(status.is_ok(), case == "nothing", "{case}");
            }
        }
    }
}

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Inside,
    Secret,
    Outside,
}

enum ShellDirectoryChange {
    Change { directory: PathBuf, push: bool },
    Back,
    Pop,
    Swap,
}

#[derive(Clone)]
struct ShellDirectories {
    current: PathBuf,
    previous: Option<PathBuf>,
    stack: Vec<PathBuf>,
}

impl ShellDirectories {
    fn new(current: PathBuf) -> Self {
        Self {
            current,
            previous: None,
            stack: Vec::new(),
        }
    }
}

struct SecretPath {
    path: PathBuf,
    registered: PathBuf,
}

impl SecretPath {
    fn new(path: PathBuf) -> Self {
        let registered = canonicalize_lenient(&path).unwrap_or_else(|| path.clone());
        Self { path, registered }
    }

    fn current(&self) -> Option<PathBuf> {
        canonicalize_lenient(&self.path).filter(|current| *current != self.registered)
    }
}

pub(crate) struct ReadScope {
    pub(crate) worktree: PathBuf,
    home: Option<PathBuf>,
    user: Option<String>,
    data_dir: Vec<PathBuf>,
    secrets: Vec<SecretPath>,
    credential_files: Vec<PathBuf>,
}

impl ReadScope {
    pub(crate) fn new(
        worktree: &Path,
        data_dir: &Path,
        home: Option<PathBuf>,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Self {
        let worktree = worktree
            .canonicalize()
            .unwrap_or_else(|_| worktree.to_path_buf());
        let home = home
            .filter(|home| !home.as_os_str().is_empty())
            .map(|home| absolute_in(&worktree, home));
        let mut secrets = Vec::new();
        let mut credential_files = Vec::new();
        if let Some(home) = &home {
            for relative in [
                ".ssh",
                ".aws",
                ".config/gh",
                ".config/glab-cli",
                ".config/gcloud",
                ".config/git/credentials",
                ".azure",
                ".docker/config.json",
                ".netrc",
                "_netrc",
                ".git-credentials",
                ".npmrc",
                ".pypirc",
                ".codex/auth.json",
                ".claude/.credentials.json",
            ] {
                push_secret(&mut secrets, home.join(relative));
            }
            #[cfg(unix)]
            push_secret(
                &mut secrets,
                home.join(".local/share/devin/credentials.toml"),
            );
        }
        let env_path = |key: &str| env_configured_path(&env, key, &worktree);
        for key in [
            "GH_CONFIG_DIR",
            "GLAB_CONFIG_DIR",
            "CLOUDSDK_CONFIG",
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AZURE_CONFIG_DIR",
            "NETRC",
        ] {
            if let Some(path) = env_path(key) {
                push_secret(&mut secrets, path);
            }
        }
        if let Some(path) = env_path("NPM_CONFIG_USERCONFIG") {
            credential_files.push(canonicalize_lenient(&path).unwrap_or(path));
        }
        if let Some(path) = env_path("DOCKER_CONFIG") {
            push_secret(&mut secrets, path.join("config.json"));
        }
        if let Some(path) = env_path("XDG_CONFIG_HOME") {
            push_secret(&mut secrets, path.join("gh"));
            push_secret(&mut secrets, path.join("glab-cli"));
            push_secret(&mut secrets, path.join("gcloud"));
            push_secret(&mut secrets, path.join("git/credentials"));
        }
        if let Some(path) = env_path("CODEX_HOME") {
            push_secret(&mut secrets, path.join("auth.json"));
        }
        if let Some(path) = env_path("CLAUDE_CONFIG_DIR") {
            push_secret(&mut secrets, path.join(".credentials.json"));
        }
        #[cfg(unix)]
        if let Some(path) = env_path("XDG_DATA_HOME") {
            push_secret(&mut secrets, path.join("devin/credentials.toml"));
        }
        #[cfg(windows)]
        if let Some(path) = env_path("APPDATA") {
            push_secret(&mut secrets, path.join("devin/credentials.toml"));
        }
        add_keychain_secrets(&mut secrets, home.as_deref(), &env, &worktree);
        let user = ["USER", "LOGNAME", "USERNAME"].iter().find_map(|key| {
            env(key).and_then(|value| {
                let value = value.to_string_lossy().into_owned();
                (!value.is_empty()).then_some(value)
            })
        });
        Self {
            worktree,
            home,
            user,
            data_dir: vec![canonical_or_given(data_dir)],
            secrets,
            credential_files,
        }
    }

    pub(crate) fn denied_paths(&self) -> Vec<PathBuf> {
        let mut denied: Vec<PathBuf> = Vec::new();
        for path in self
            .secrets
            .iter()
            .flat_map(|secret| [&secret.path, &secret.registered])
            .chain(&self.data_dir)
            .chain(&self.credential_files)
        {
            let target = deny_target(path);
            if !denied.contains(&target) {
                denied.push(target);
            }
        }
        denied
    }

    pub(crate) async fn git_config_files(
        &self,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Vec<PathBuf> {
        let config_root = env_configured_path(&env, "XDG_CONFIG_HOME", &self.worktree)
            .or_else(|| self.home.as_ref().map(|home| home.join(".config")));
        let shared = config_root.iter().flat_map(|root| {
            ["config", "ignore", "attributes"].map(|name| root.join("git").join(name))
        });
        let mut files = self
            .home
            .iter()
            .map(|home| home.join(".gitconfig"))
            .chain(shared)
            .collect::<Vec<_>>();
        let values = ["HOME", "XDG_CONFIG_HOME"].map(|key| (key, env(key)));
        let environment = values
            .iter()
            .filter_map(|(key, value)| Some((*key, value.as_deref()?)))
            .collect::<Vec<_>>();
        match crewdeck_git::config_sources(&self.worktree, &environment).await {
            Ok(sources) => {
                if !sources.loaded.iter().any(|path| self.in_worktree(path)) {
                    files.extend(sources.loaded);
                    files.extend(sources.named);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "reading the Git configuration sources failed; using the default files");
            }
        }
        files.retain(|path| {
            path.is_file()
                && !self.in_worktree(path)
                && !matches!(self.classify(path), (Access::Secret, _))
        });
        files
    }

    fn in_worktree(&self, path: &Path) -> bool {
        path.starts_with(&self.worktree)
            || path
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(&self.worktree))
    }

    pub(crate) fn for_builder(
        worktree: &Path,
        data_dir: &Path,
        taken_over_in: Option<&Path>,
    ) -> Self {
        let mut scope = Self::new(worktree, data_dir, dirs::home_dir(), |key| {
            std::env::var_os(key)
        });
        scope.data_dir.extend(taken_over_in.map(canonical_or_given));
        scope
    }

    pub(crate) fn classify(&self, raw: &Path) -> (Access, PathBuf) {
        self.classify_in(&self.worktree, raw)
    }

    pub(crate) fn has_unresolvable_tilde(&self, raw: &Path) -> bool {
        let Some(Component::Normal(first)) = raw.components().next() else {
            return false;
        };
        let first = first.to_string_lossy();
        let Some(name) = first.strip_prefix('~') else {
            return false;
        };
        if !name.is_empty() && Some(name) != self.user.as_deref() {
            return true;
        }
        self.home.is_none()
    }

    fn classify_in(&self, base: &Path, raw: &Path) -> (Access, PathBuf) {
        let unresolvable = self.has_unresolvable_tilde(raw);
        if unresolvable {
            let access = if crewdeck_git::is_env_file_name(raw) {
                Access::Secret
            } else {
                Access::Outside
            };
            return (access, raw.to_path_buf());
        }
        let candidate = self.absolutize_in(base, raw);
        let resolved = resolve_path(&candidate);
        let shown = resolved.clone().unwrap_or(candidate);
        if crewdeck_git::is_env_file_name(raw)
            || resolved
                .as_deref()
                .is_some_and(crewdeck_git::is_env_file_name)
        {
            return (Access::Secret, shown);
        }
        let Some(resolved) = resolved else {
            return (Access::Outside, shown);
        };
        let configured_secret = self
            .secret_root(|secret| within_secret(&resolved, secret))
            .is_some();
        let data_secret = self
            .data_dir
            .iter()
            .any(|secret| self.data_secret_applies(&resolved, secret));
        if configured_secret || data_secret {
            return (Access::Secret, shown);
        }
        if resolved.starts_with(&self.worktree) {
            if self.is_package_credential_file(raw, &resolved) {
                return (Access::Outside, shown);
            }
            if crewdeck_git::has_stream_suffix(raw) || crewdeck_git::has_stream_suffix(&resolved) {
                return (Access::Outside, shown);
            }
            return (Access::Inside, shown);
        }
        (Access::Outside, shown)
    }

    fn data_secret_applies(&self, resolved: &Path, secret: &Path) -> bool {
        within_secret(resolved, secret)
            && !(resolved.starts_with(&self.worktree) && within_secret(&self.worktree, secret))
    }

    fn is_package_credential_file(&self, raw: &Path, resolved: &Path) -> bool {
        crewdeck_git::is_package_credential_file_name(raw)
            || crewdeck_git::is_package_credential_file_name(resolved)
            || self
                .credential_files
                .iter()
                .any(|configured| configured_file_matches(configured, resolved))
    }

    pub(crate) fn configured_credential_within(&self, dir: &Path) -> Option<PathBuf> {
        self.credential_files
            .iter()
            .find(|configured| configured_file_within(configured, dir))
            .cloned()
    }

    pub(crate) fn secret_store_within(&self, dir: &Path) -> Option<PathBuf> {
        if let Some(secret) = self.secret_root(|secret| configured_file_within(secret, dir)) {
            return Some(secret);
        }
        self.data_dir
            .iter()
            .find(|secret| {
                configured_file_within(secret, dir)
                    && !(within_secret(dir, &self.worktree)
                        && within_secret(&self.worktree, secret))
            })
            .cloned()
    }

    fn secret_root(&self, matches: impl Fn(&Path) -> bool) -> Option<PathBuf> {
        if let Some(secret) = self
            .secrets
            .iter()
            .find(|secret| matches(&secret.registered))
        {
            return Some(secret.registered.clone());
        }
        self.secrets
            .iter()
            .filter_map(SecretPath::current)
            .find(|current| matches(current))
    }

    pub(crate) fn secret_path_in_command(
        &self,
        command: &str,
        workdir: Option<&Path>,
    ) -> Option<PathBuf> {
        let base = match workdir {
            Some(dir) => self.absolutize_in(&self.worktree, dir),
            None => self.worktree.clone(),
        };
        let mut directories = ShellDirectories::new(base);
        self.secret_path_in_command_state(command, &mut directories, 0)
    }

    pub(crate) fn command_stays_inside(&self, command: &str) -> bool {
        crewdeck_types::command_path_parts(command)
            .all(|part| self.classify(Path::new(part)).0 == Access::Inside)
    }

    fn secret_path_in_command_state(
        &self,
        command: &str,
        directories: &mut ShellDirectories,
        depth: usize,
    ) -> Option<PathBuf> {
        if depth >= NESTED_SHELL_SCAN_MAX_DEPTH {
            return None;
        }
        let expanded = expand_command_home(command, self.home.as_deref());
        for segment in shell_segments(&expanded) {
            let words = shell_words::split(&segment)
                .unwrap_or_else(|_| segment.split_whitespace().map(str::to_owned).collect());
            if words.is_empty() {
                continue;
            }
            let scan_words = shell_scan_words(&words, &segment);
            if let Some(nested) = nested_shell_command(&words) {
                let nested_path = match nested {
                    NestedShellCommand::Subprocess(script) => {
                        let mut nested_directories = directories.clone();
                        self.secret_path_in_command_state(
                            &script,
                            &mut nested_directories,
                            depth + 1,
                        )
                    }
                    NestedShellCommand::SameShell(script) => {
                        self.secret_path_in_command_state(&script, directories, depth + 1)
                    }
                };
                if let Some(path) = nested_path {
                    return Some(path);
                }
            }
            let directory_change = shell_directory_change(&words, self.home.as_deref());
            let base_secret = self.is_secret_path(&directories.current);
            for word in &scan_words {
                for fragment in command_path_fragments(word) {
                    if !command_path_like(fragment) && (!base_secret || directory_change.is_some())
                    {
                        continue;
                    }
                    let (access, path) =
                        self.classify_in(&directories.current, Path::new(fragment));
                    if access == Access::Secret {
                        return Some(path);
                    }
                }
            }
            if let Some(change) = directory_change
                && let Some(path) = self.apply_directory_change(directories, change)
            {
                return Some(path);
            }
        }
        None
    }

    fn is_secret_path(&self, path: &Path) -> bool {
        matches!(self.classify_in(&self.worktree, path), (Access::Secret, _))
    }

    fn apply_directory_change(
        &self,
        directories: &mut ShellDirectories,
        change: ShellDirectoryChange,
    ) -> Option<PathBuf> {
        let (target, action) = match change {
            ShellDirectoryChange::Change { directory, push } => {
                (directory, DirectoryAction::Enter { push })
            }
            ShellDirectoryChange::Back => (
                directories.previous.clone()?,
                DirectoryAction::Enter { push: false },
            ),
            ShellDirectoryChange::Pop => (directories.stack.last().cloned()?, DirectoryAction::Pop),
            ShellDirectoryChange::Swap => {
                (directories.stack.last().cloned()?, DirectoryAction::Swap)
            }
        };
        let (access, path) = self.classify_in(&directories.current, &target);
        if access == Access::Secret {
            return Some(path);
        }
        let next = if path.is_absolute() || is_network_path(&path) {
            path
        } else {
            self.absolutize_in(&directories.current, &target)
        };
        let old = std::mem::replace(&mut directories.current, next);
        directories.previous = Some(old.clone());
        match action {
            DirectoryAction::Enter { push: true } => directories.stack.push(old),
            DirectoryAction::Enter { push: false } => {}
            DirectoryAction::Pop => {
                directories.stack.pop();
            }
            DirectoryAction::Swap => {
                if let Some(top) = directories.stack.last_mut() {
                    *top = old;
                }
            }
        }
        None
    }

    fn absolutize_in(&self, base: &Path, raw: &Path) -> PathBuf {
        let expanded = expand_home(raw, self.home.as_deref(), self.user.as_deref());
        if expanded.is_absolute() || is_network_path(&expanded) {
            expanded
        } else {
            base.join(expanded)
        }
    }
}

pub(crate) const NESTED_SHELL_SCAN_MAX_DEPTH: usize = 16;

#[cfg(not(windows))]
fn shell_scan_words(words: &[String], _: &str) -> Vec<String> {
    words.to_vec()
}

#[cfg(windows)]
fn shell_scan_words(words: &[String], segment: &str) -> Vec<String> {
    let mut scan_words = words.to_vec();
    for token in segment.split_whitespace() {
        if !scan_words.iter().any(|word| word == token) {
            scan_words.push(token.to_owned());
        }
    }
    scan_words
}

enum DirectoryAction {
    Enter { push: bool },
    Pop,
    Swap,
}

fn env_configured_path(
    env: &impl Fn(&str) -> Option<OsString>,
    key: &str,
    worktree: &Path,
) -> Option<PathBuf> {
    env(key)
        .filter(|value| !value.is_empty())
        .map(|value| absolute_in(worktree, PathBuf::from(value)))
}

fn absolute_in(base: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

fn push_secret(secrets: &mut Vec<SecretPath>, path: PathBuf) {
    secrets.push(SecretPath::new(path));
}

#[cfg(target_os = "linux")]
fn add_keychain_secrets(
    secrets: &mut Vec<SecretPath>,
    home: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
    worktree: &Path,
) {
    if let Some(home) = home {
        push_secret(secrets, home.join(".local/share/keyrings"));
        push_secret(secrets, home.join(".local/share/kwalletd"));
    }
    if let Some(path) = env_configured_path(env, "XDG_DATA_HOME", worktree) {
        push_secret(secrets, path.join("keyrings"));
        push_secret(secrets, path.join("kwalletd"));
    }
}

#[cfg(target_os = "macos")]
fn add_keychain_secrets(
    secrets: &mut Vec<SecretPath>,
    home: Option<&Path>,
    _env: &impl Fn(&str) -> Option<OsString>,
    _worktree: &Path,
) {
    if let Some(home) = home {
        push_secret(secrets, home.join("Library/Keychains"));
        push_secret(secrets, home.join("Library/Application Support/glab-cli"));
    }
    push_secret(secrets, PathBuf::from("/Library/Keychains"));
}

#[cfg(target_os = "windows")]
fn add_keychain_secrets(
    secrets: &mut Vec<SecretPath>,
    _home: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
    worktree: &Path,
) {
    if let Some(appdata) = env_configured_path(env, "APPDATA", worktree) {
        push_secret(secrets, appdata.join("Microsoft/Credentials"));
        push_secret(secrets, appdata.join("Microsoft/Protect"));
        push_secret(secrets, appdata.join("GitHub CLI"));
        push_secret(secrets, appdata.join("gcloud"));
    }
    if let Some(local) = env_configured_path(env, "LOCALAPPDATA", worktree) {
        push_secret(secrets, local.join("Microsoft/Credentials"));
        push_secret(secrets, local.join("glab-cli"));
        push_secret(secrets, local.join("Microsoft/Vault"));
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn add_keychain_secrets(
    _secrets: &mut Vec<SecretPath>,
    _home: Option<&Path>,
    _env: &impl Fn(&str) -> Option<OsString>,
    _worktree: &Path,
) {
}

fn expand_command_home(command: &str, home: Option<&Path>) -> String {
    let Some(home) = home.and_then(|home| home.to_str()) else {
        return command.to_owned();
    };
    command
        .replace("${HOME}", home)
        .replace("$HOME", home)
        .replace("%USERPROFILE%", home)
}

fn command_path_fragments(token: &str) -> Vec<&str> {
    let mut fragments = Vec::new();
    for fragment in token.split(|ch| {
        matches!(
            ch,
            '(' | ')' | '<' | '>' | ';' | '&' | '|' | '`' | '\'' | '"'
        )
    }) {
        let fragment = fragment.trim();
        if fragment.is_empty() {
            continue;
        }
        fragments.push(fragment);
        if let Some((_, value)) = fragment.split_once('=') {
            fragments.push(value);
        }
    }
    fragments
}

fn command_path_like(fragment: &str) -> bool {
    fragment.contains('/')
        || fragment.contains('\\')
        || fragment.starts_with('~')
        || crewdeck_git::is_env_file_name(Path::new(fragment))
}

fn shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for ch in command.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !single {
            current.push(ch);
            escaped = true;
            continue;
        }
        if ch == '\'' && !double {
            single = !single;
            current.push(ch);
            continue;
        }
        if ch == '"' && !single {
            double = !double;
            current.push(ch);
            continue;
        }
        if !single && !double && matches!(ch, ';' | '&' | '|' | '(' | ')' | '{' | '}' | '\n') {
            if !current.trim().is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn shell_directory_change(words: &[String], home: Option<&Path>) -> Option<ShellDirectoryChange> {
    let words = shell_invocation(words)?;
    let command = *words.first()?;
    let arguments = &words[1..];
    if command == "popd" {
        return arguments.is_empty().then_some(ShellDirectoryChange::Pop);
    }
    if command != "cd" && command != "pushd" {
        return None;
    }
    let mut index = 0;
    while index < arguments.len() && shell_directory_option(arguments[index]) {
        index += 1;
    }
    let mut options_ended = false;
    if arguments.get(index) == Some(&"--") {
        index += 1;
        options_ended = true;
    }
    let remaining = &arguments[index..];
    let Some(&directory) = remaining.first() else {
        if command == "pushd" {
            return Some(ShellDirectoryChange::Swap);
        }
        return home.map(|home| ShellDirectoryChange::Change {
            directory: home.to_path_buf(),
            push: false,
        });
    };
    if remaining.len() != 1 {
        return None;
    }
    if command == "cd" && directory == "-" {
        return Some(ShellDirectoryChange::Back);
    }
    if directory.starts_with('-') && !options_ended {
        return None;
    }
    Some(ShellDirectoryChange::Change {
        directory: PathBuf::from(directory),
        push: command == "pushd",
    })
}

fn shell_directory_option(word: &str) -> bool {
    let Some(options) = word.strip_prefix('-') else {
        return false;
    };
    !options.is_empty() && options.chars().all(|ch| matches!(ch, 'P' | 'L'))
}

pub(crate) fn shell_command_words(words: &[String]) -> Vec<&str> {
    let mut command = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = words[index].as_str();
        if shell_redirection(word) {
            index += if shell_redirection_needs_target(word) {
                2
            } else {
                1
            };
            continue;
        }
        command.push(word);
        index += 1;
    }
    command
}

fn shell_redirection(word: &str) -> bool {
    let operator = word.trim_start_matches(|ch: char| ch.is_ascii_digit());
    operator.starts_with('>') || operator.starts_with('<')
}

fn shell_redirection_needs_target(word: &str) -> bool {
    let operator = word.trim_start_matches(|ch: char| ch.is_ascii_digit());
    matches!(operator, ">" | ">>" | "<" | "<<" | "<>")
}

pub(crate) fn shell_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic())
        && chars.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

pub(crate) enum NestedShellCommand {
    Subprocess(String),
    SameShell(String),
}

pub(crate) fn nested_shell_command(words: &[String]) -> Option<NestedShellCommand> {
    let invocation = shell_invocation(words)?;
    let command = *invocation.first()?;
    let arguments = &invocation[1..];
    if command == "eval" {
        let script = arguments.join(" ");
        return (!script.is_empty()).then_some(NestedShellCommand::SameShell(script));
    }
    if !shell_executable(command) {
        return None;
    }
    match shell_script(arguments) {
        ShellScript::Argument(script) => Some(NestedShellCommand::Subprocess(script.to_owned())),
        ShellScript::Input | ShellScript::Elsewhere => None,
    }
}

fn shell_invocation(words: &[String]) -> Option<Vec<&str>> {
    let words = shell_command_words(words);
    let mut command_at = words.iter().position(|word| !shell_assignment(word))?;
    while matches!(
        words.get(command_at).copied(),
        Some("then" | "do" | "else" | "time" | "command" | "builtin")
    ) {
        command_at += 1;
    }
    (command_at < words.len()).then(|| words[command_at..].to_vec())
}

pub(crate) fn shell_executable(command: &str) -> bool {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    matches!(name, "sh" | "bash" | "dash" | "ash" | "ksh" | "zsh")
}

pub(crate) enum ShellScript<'a> {
    Argument(&'a str),
    Input,
    Elsewhere,
}

pub(crate) fn shell_script<T: AsRef<str>>(arguments: &[T]) -> ShellScript<'_> {
    let mut index = 0;
    let mut reads_input = false;
    while let Some(options) = arguments
        .get(index)
        .and_then(|argument| argument.as_ref().strip_prefix('-'))
    {
        if matches!(options, "" | "-") {
            index += 1;
            break;
        }
        if options.starts_with('-') {
            index += if matches!(options, "-init-file" | "-rcfile") {
                2
            } else {
                1
            };
            continue;
        }
        if options.contains('c') {
            return arguments
                .get(index + 1)
                .map_or(ShellScript::Elsewhere, |script| {
                    ShellScript::Argument(script.as_ref())
                });
        }
        reads_input |= options.contains('s');
        index += if options.ends_with('o') || options.ends_with('O') {
            2
        } else {
            1
        };
    }
    if reads_input || index >= arguments.len() {
        ShellScript::Input
    } else {
        ShellScript::Elsewhere
    }
}

fn expand_home(raw: &Path, home: Option<&Path>, user: Option<&str>) -> PathBuf {
    let first = raw.components().next();
    let is_home = first.is_some_and(|component| {
        component == Component::Normal(std::ffi::OsStr::new("~"))
            || component
                .as_os_str()
                .to_str()
                .and_then(|name| name.strip_prefix('~'))
                .is_some_and(|name| !name.is_empty() && Some(name) == user)
    });
    if !is_home {
        return raw.to_path_buf();
    }
    let Some(home) = home else {
        return raw.to_path_buf();
    };
    let mut expanded = home.to_path_buf();
    for component in raw.components().skip(1) {
        expanded.push(component.as_os_str());
    }
    expanded
}

fn resolve_path(candidate: &Path) -> Option<PathBuf> {
    if is_network_path(candidate) {
        return None;
    }
    if let Ok(canonical) = candidate.canonicalize() {
        return Some(canonical);
    }
    canonicalize_lenient(candidate)
}

pub(crate) fn is_network_path(path: &Path) -> bool {
    let path = path.as_os_str().to_string_lossy();
    is_unc_path(&path) || is_automount_path(&path)
}

fn is_unc_path(path: &str) -> bool {
    if cfg!(not(target_os = "windows")) && !path.starts_with("\\\\") {
        return false;
    }
    let mut chars = path.chars();
    if !chars.next().is_some_and(is_network_separator)
        || !chars.next().is_some_and(is_network_separator)
    {
        return false;
    }
    let mut parts = chars.as_str().split(is_network_separator);
    let Some(first) = parts.next() else {
        return false;
    };
    if first.is_empty() {
        return false;
    }
    if first != "?" && first != "." {
        return true;
    }
    let Some(namespace) = parts.next() else {
        return false;
    };
    if !namespace.eq_ignore_ascii_case("UNC") {
        return false;
    }
    parts.next().is_some_and(|host| !host.is_empty())
}

fn is_network_separator(ch: char) -> bool {
    matches!(ch, '/' | '\\')
}

fn is_automount_path(path: &str) -> bool {
    if !path.starts_with('/') {
        return false;
    }
    let mut depth = 0usize;
    let mut first: Option<&str> = None;
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if depth > 0 {
                depth -= 1;
                if depth == 0 {
                    first = None;
                }
            }
            continue;
        }
        if depth == 1 && first.is_some_and(|first| first.eq_ignore_ascii_case("net")) {
            return true;
        }
        if depth == 0 {
            first = Some(part);
        }
        depth += 1;
    }
    false
}

fn deny_target(path: &Path) -> PathBuf {
    let mut target = canonical_or_given(path);
    if cfg!(target_os = "linux") {
        while target.parent().is_some_and(|parent| !parent.exists()) {
            target.pop();
        }
    }
    target
}

fn canonical_or_given(path: &Path) -> PathBuf {
    canonicalize_lenient(path).unwrap_or_else(|| path.to_path_buf())
}

pub(crate) fn canonicalize_lenient(path: &Path) -> Option<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        if let Ok(mut canonical) = existing.canonicalize() {
            if missing.iter().any(|part| part == "..") {
                return None;
            }
            for part in missing.iter().rev() {
                canonical.push(part);
            }
            return Some(canonical);
        }
        missing.push(existing.file_name()?.to_os_string());
        if !existing.pop() {
            return None;
        }
    }
}

fn configured_file_within(configured: &Path, dir: &Path) -> bool {
    if within_secret(configured, dir) {
        return true;
    }
    let normalized = configured
        .canonicalize()
        .ok()
        .or_else(|| canonicalize_lenient(configured));
    normalized
        .as_deref()
        .is_some_and(|normalized| within_secret(normalized, dir))
}

fn configured_file_matches(configured: &Path, resolved: &Path) -> bool {
    if same_configured_file(resolved, configured) {
        return true;
    }
    let normalized = configured
        .canonicalize()
        .ok()
        .or_else(|| canonicalize_lenient(configured));
    normalized
        .as_deref()
        .is_some_and(|normalized| same_configured_file(resolved, normalized))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn same_configured_file(path: &Path, configured: &Path) -> bool {
    path.to_string_lossy().to_lowercase() == configured.to_string_lossy().to_lowercase()
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn same_configured_file(path: &Path, configured: &Path) -> bool {
    path == configured
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn within_secret(path: &Path, root: &Path) -> bool {
    let path = path.to_string_lossy().to_lowercase();
    let root = root.to_string_lossy().to_lowercase();
    Path::new(&path).starts_with(Path::new(&root))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn within_secret(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    use super::{Access, ReadScope, is_network_path};

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        home: PathBuf,
        data: PathBuf,
        worktree: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let root = temp.path().to_path_buf();
            let home = root.join("home");
            let data = root.join("data");
            let worktree = data.join("worktrees/task");
            std::fs::create_dir_all(&home).expect("home");
            std::fs::create_dir_all(&worktree).expect("worktree");
            Self {
                _temp: temp,
                root,
                home,
                data,
                worktree,
            }
        }

        fn scope(&self) -> ReadScope {
            ReadScope::new(&self.worktree, &self.data, Some(self.home.clone()), |_| {
                None
            })
        }

        fn scope_with_env(&self, key: &'static str, value: &Path) -> ReadScope {
            let value = value.as_os_str().to_owned();
            ReadScope::new(
                &self.worktree,
                &self.data,
                Some(self.home.clone()),
                move |name| {
                    if name == key {
                        Some(OsString::from(&value))
                    } else {
                        None
                    }
                },
            )
        }
    }

    fn canonical(path: &Path) -> PathBuf {
        path.canonicalize().expect("canonical path")
    }

    #[test]
    fn reads_inside_the_worktree_are_inside_for_relative_and_absolute_paths() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.worktree.join("src")).expect("src");
        std::fs::write(fixture.worktree.join("src/main.rs"), "fn main() {}\n").expect("main");
        let scope = fixture.scope();
        let expected = canonical(&fixture.worktree.join("src/main.rs"));

        assert_eq!(
            scope.classify(Path::new("src/main.rs")),
            (Access::Inside, expected.clone())
        );
        assert_eq!(
            scope.classify(&fixture.worktree.join("src/main.rs")),
            (Access::Inside, expected)
        );
    }

    #[test]
    fn ssh_reads_are_secret_when_the_file_exists() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.home.join(".ssh")).expect("ssh");
        std::fs::write(fixture.home.join(".ssh/id_rsa"), "key\n").expect("key");
        let scope = fixture.scope();
        let expected = canonical(&fixture.home.join(".ssh/id_rsa"));

        assert_eq!(
            scope.classify(Path::new("~/.ssh/id_rsa")),
            (Access::Secret, expected.clone())
        );
        assert_eq!(
            scope.classify(&fixture.home.join(".ssh/id_rsa")),
            (Access::Secret, expected)
        );
    }

    #[test]
    fn ssh_reads_are_secret_when_the_file_does_not_exist() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            matches!(
                scope.classify(Path::new("~/.ssh/id_rsa")),
                (Access::Secret, _)
            ),
            "tilde ssh read"
        );
        assert!(
            matches!(
                scope.classify(&fixture.home.join(".ssh/id_rsa")),
                (Access::Secret, _)
            ),
            "absolute ssh read"
        );
    }

    #[test]
    fn env_files_inside_the_worktree_are_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for name in [".env", "sub/.env.local", ".ENV"] {
            assert!(
                matches!(scope.classify(Path::new(name)), (Access::Secret, _)),
                "{name}"
            );
        }
        for name in [".env.example", "sub/.env.sample", ".env.template"] {
            assert!(
                matches!(scope.classify(Path::new(name)), (Access::Inside, _)),
                "{name}"
            );
        }
    }

    #[test]
    fn network_paths_are_recognized_lexically() {
        for path in [
            "/net/fileserver/notes.txt",
            "/Net/fileserver/notes.txt",
            "/tmp/../net/fileserver/notes.txt",
            "/net/../net/fileserver/notes.txt",
            "/net/fileserver/..",
            "/tmp/../net/fileserver/..",
        ] {
            assert!(is_network_path(Path::new(path)), "{path}");
        }

        #[cfg(target_os = "windows")]
        for path in [
            "\\\\evil\\share\\file",
            "//evil/share/file",
            "\\\\?\\UNC\\evil\\share\\file",
            "//?/UNC/evil/share/file",
            "\\/evil/share/file",
        ] {
            assert!(is_network_path(Path::new(path)), "{path}");
        }

        for path in [
            "net/fileserver/notes.txt",
            "/net",
            "/net/",
            "\\net\\fileserver\\notes.txt",
            "\\\\?\\C:\\inside.txt",
            "\\\\?\\UNC\\",
            "notes.txt",
            "/network/fileserver/notes.txt",
            "/tmp/../network/fileserver/notes.txt",
            "/net/../tmp/notes.txt",
        ] {
            assert!(!is_network_path(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn network_reads_are_outside_without_joining_the_worktree() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        let raw = "/net/fileserver/notes.txt";
        assert_eq!(
            scope.classify(Path::new(raw)),
            (Access::Outside, PathBuf::from(raw))
        );
        #[cfg(target_os = "windows")]
        for raw in [
            "\\\\evil\\share\\file",
            "//evil/share/file",
            "\\\\?\\UNC\\evil\\share\\file",
        ] {
            assert_eq!(
                scope.classify(Path::new(raw)),
                (Access::Outside, PathBuf::from(raw)),
                "{raw}"
            );
        }
        #[cfg(target_os = "windows")]
        assert!(matches!(
            scope.classify(Path::new("//evil/share/.env")),
            (Access::Secret, _)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_posix_double_slash_secret_path_is_secret() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.home.join(".ssh")).expect("ssh");
        std::fs::write(fixture.home.join(".ssh/id_rsa"), "key\n").expect("key");
        let path = format!("/{}", fixture.home.join(".ssh/id_rsa").display());
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new(&path)),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn package_credential_files_inside_the_worktree_are_outside() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for name in [
            ".npmrc",
            "sub/.yarnrc.yml",
            ".pypirc",
            ".netrc",
            ".git-credentials",
        ] {
            let path = fixture.worktree.join(name);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
            std::fs::write(&path, "registry = example\n").expect("credential file");
            assert!(
                matches!(scope.classify(Path::new(name)), (Access::Outside, _)),
                "{name}"
            );
        }
    }

    #[test]
    fn home_package_config_reads_are_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for name in [".npmrc", ".pypirc"] {
            std::fs::write(fixture.home.join(name), "registry = example\n").expect("config");
            assert!(
                matches!(
                    scope.classify(&fixture.home.join(name)),
                    (Access::Secret, _)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn npm_config_userconfig_inside_the_worktree_is_outside_with_a_custom_name() {
        let fixture = Fixture::new();
        let config = fixture.worktree.join("company-npm-config");
        std::fs::write(&config, "registry = example\n").expect("npm config");
        let scope = fixture.scope_with_env("NPM_CONFIG_USERCONFIG", &config);

        assert_eq!(
            scope.classify(Path::new("company-npm-config")),
            (Access::Outside, canonical(&config))
        );
        assert_eq!(
            scope.configured_credential_within(&canonical(&fixture.worktree)),
            Some(canonical(&config))
        );
    }

    #[test]
    fn stream_suffixed_env_names_are_secret_and_other_stream_names_are_outside() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for name in [".env::$DATA", ".env.local:stream", "sub/.env:stream"] {
            assert!(
                matches!(scope.classify(Path::new(name)), (Access::Secret, _)),
                "{name}"
            );
        }
        assert!(matches!(
            scope.classify(Path::new("notes.txt:stream")),
            (Access::Outside, _)
        ));
    }

    #[test]
    fn a_shell_command_naming_an_env_stream_is_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("cat .env::$DATA", None)
                .is_some()
        );
    }

    #[test]
    fn escaping_into_the_data_dir_is_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new("../../outside.txt")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn escaping_to_a_non_secret_sibling_is_outside_with_the_resolved_path() {
        let fixture = Fixture::new();
        let outside = fixture.root.join("sibling/outside.txt");
        std::fs::create_dir_all(outside.parent().expect("sibling")).expect("sibling dir");
        std::fs::write(&outside, "outside\n").expect("outside");
        let scope = fixture.scope();

        assert_eq!(
            scope.classify(Path::new("../../../sibling/outside.txt")),
            (Access::Outside, canonical(&outside))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_symlink_to_an_ssh_file_is_secret() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.home.join(".ssh")).expect("ssh");
        std::fs::write(fixture.home.join(".ssh/id_rsa"), "key\n").expect("key");
        std::os::unix::fs::symlink(
            fixture.home.join(".ssh/id_rsa"),
            fixture.worktree.join("link.txt"),
        )
        .expect("symlink");
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new("link.txt")),
            (Access::Secret, _)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_symlink_to_a_non_secret_file_is_outside() {
        let fixture = Fixture::new();
        let outside = fixture.root.join("outside.txt");
        std::fs::write(&outside, "outside\n").expect("outside");
        std::os::unix::fs::symlink(&outside, fixture.worktree.join("link.txt")).expect("symlink");
        let scope = fixture.scope();

        assert_eq!(
            scope.classify(Path::new("link.txt")),
            (Access::Outside, canonical(&outside))
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_innocuously_named_symlink_to_an_env_file_is_secret() {
        let fixture = Fixture::new();
        std::fs::write(fixture.worktree.join(".env"), "TOKEN=secret\n").expect("env");
        std::os::unix::fs::symlink(
            fixture.worktree.join(".env"),
            fixture.worktree.join("config.txt"),
        )
        .expect("symlink");
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new("config.txt")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn a_data_dir_file_is_secret() {
        let fixture = Fixture::new();
        let database = fixture.data.join("crewdeck.db");
        std::fs::write(&database, "database\n").expect("database");
        let scope = fixture.scope();

        assert_eq!(
            scope.classify(&database),
            (Access::Secret, canonical(&database))
        );
    }

    #[test]
    fn a_builder_on_taken_over_work_is_kept_out_of_both_data_folders() {
        let fixture = Fixture::new();
        let taken = fixture.data.join("taken-over/computer");
        let worktree = taken.join("worktrees/task");
        let own = worktree.join("hello.txt");
        write(&own, "hello\n");
        let scope = ReadScope::for_builder(&worktree, &taken, Some(&fixture.data));

        for secret in [
            fixture.data.join("cli-control.json"),
            fixture.data.join("taken-over/other/copy.db"),
            taken.join("copy.db"),
        ] {
            write(&secret, "secret\n");
            assert_eq!(
                scope.classify(&secret),
                (Access::Secret, canonical(&secret))
            );
        }
        assert_eq!(
            scope.secret_path_in_command("cat ../../../../cli-control.json", None),
            Some(canonical(&fixture.data.join("cli-control.json")))
        );
        assert_eq!(scope.classify(&own), (Access::Inside, canonical(&own)));
        assert_eq!(scope.secret_path_in_command("cat hello.txt", None), None);
        assert_eq!(scope.secret_store_within(&worktree), None);

        let denied = scope.denied_paths();
        for folder in [&fixture.data, &taken] {
            assert!(denied.contains(&canonical(folder)), "{denied:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_ssh_directory_protects_reads_through_its_target() {
        let fixture = Fixture::new();
        let target = fixture.root.join("real-ssh");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::write(target.join("id_rsa"), "key\n").expect("key");
        std::os::unix::fs::symlink(&target, fixture.home.join(".ssh")).expect("ssh symlink");
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(&target.join("id_rsa")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn an_environment_secret_override_is_secret() {
        let fixture = Fixture::new();
        let gh = fixture.root.join("gh-config");
        std::fs::create_dir_all(&gh).expect("gh");
        std::fs::write(gh.join("hosts.yml"), "token\n").expect("hosts");
        let scope = fixture.scope_with_env("GH_CONFIG_DIR", &gh);

        assert!(matches!(
            scope.classify(&gh.join("hosts.yml")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn the_gitlab_program_settings_are_secret() {
        let fixture = Fixture::new();
        let moved = fixture.root.join("glab-config");
        let usual = fixture.home.join(".config/glab-cli");
        for folder in [&moved, &usual] {
            write(&folder.join("config.yml"), "token");
        }
        let scope = fixture.scope_with_env("GLAB_CONFIG_DIR", &moved);

        for folder in [moved, usual] {
            assert!(matches!(
                scope.classify(&folder.join("config.yml")),
                (Access::Secret, _)
            ));
        }
    }

    #[test]
    fn an_environment_secret_store_inside_the_worktree_is_secret() {
        let fixture = Fixture::new();
        let credentials = fixture.worktree.join("aws-credentials");
        std::fs::write(
            &credentials,
            "key
",
        )
        .expect("credentials");
        let scope = fixture.scope_with_env("AWS_SHARED_CREDENTIALS_FILE", &credentials);

        assert!(matches!(
            scope.classify(Path::new("aws-credentials")),
            (Access::Secret, _)
        ));
        assert!(matches!(scope.classify(&credentials), (Access::Secret, _)));
    }

    #[test]
    fn an_environment_secret_directory_inside_the_worktree_is_secret() {
        let fixture = Fixture::new();
        let gh = fixture.worktree.join("gh-config");
        std::fs::create_dir_all(&gh).expect("gh");
        std::fs::write(
            gh.join("hosts.yml"),
            "token
",
        )
        .expect("hosts");
        let scope = fixture.scope_with_env("GH_CONFIG_DIR", &gh);

        assert!(matches!(
            scope.classify(Path::new("gh-config/hosts.yml")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn an_xdg_secret_store_inside_the_worktree_is_secret() {
        let fixture = Fixture::new();
        let xdg = fixture.worktree.join("xdg");
        std::fs::create_dir_all(xdg.join("gh")).expect("gh");
        std::fs::write(
            xdg.join("gh/hosts.yml"),
            "token
",
        )
        .expect("hosts");
        let scope = fixture.scope_with_env("XDG_CONFIG_HOME", &xdg);

        assert!(matches!(
            scope.classify(Path::new("xdg/gh/hosts.yml")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn the_git_credential_store_is_secret_under_both_config_roots() {
        let fixture = Fixture::new();
        let xdg = fixture.root.join("xdg");
        let scope = fixture.scope_with_env("XDG_CONFIG_HOME", &xdg);
        for store in [
            fixture.home.join(".config/git/credentials"),
            xdg.join("git/credentials"),
        ] {
            std::fs::create_dir_all(store.parent().expect("parent")).expect("git config dir");
            std::fs::write(&store, "https://user:token@example.com\n").expect("credentials");
            assert!(
                matches!(scope.classify(&store), (Access::Secret, _)),
                "{}",
                store.display()
            );
            let resolved = store.canonicalize().expect("resolved store");
            assert!(
                scope.denied_paths().contains(&resolved),
                "{}",
                store.display()
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn secrets_below_a_missing_folder_are_denied_once_at_that_folder() {
        let fixture = Fixture::new();
        let home = fixture.home.canonicalize().expect("home");
        std::fs::create_dir_all(home.join(".local")).expect("local");

        let denied = fixture.scope().denied_paths();

        for (missing, parent) in [
            (home.join(".config"), home.join(".config")),
            (home.join(".local/share"), home.join(".local")),
        ] {
            let below = denied
                .iter()
                .filter(|path| path.starts_with(&parent))
                .collect::<Vec<_>>();
            assert_eq!(below, vec![&missing]);
        }

        std::fs::create_dir_all(home.join(".config")).expect("config");
        let denied = fixture.scope().denied_paths();
        assert!(!denied.contains(&home.join(".config")), "{denied:?}");
        assert!(denied.contains(&home.join(".config/gh")), "{denied:?}");
    }

    #[cfg(unix)]
    #[test]
    fn secrets_behind_a_symlink_are_denied_only_at_their_real_path() {
        let fixture = Fixture::new();
        let real = fixture.root.canonicalize().expect("root").join("real");
        std::fs::create_dir_all(real.join("ssh")).expect("real ssh");
        std::os::unix::fs::symlink(real.join("ssh"), fixture.home.join(".ssh")).expect("symlink");

        let denied = fixture.scope().denied_paths();

        assert!(denied.contains(&real.join("ssh")), "{denied:?}");
        assert!(!denied.contains(&fixture.home.join(".ssh")), "{denied:?}");
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, text).expect("file");
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("run git");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn link_task_worktree(fixture: &Fixture) -> PathBuf {
        let repo = fixture.root.join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        run_git(&repo, &["init", "-q"]);
        run_git(
            &repo,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "seed",
            ],
        );
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "crewdeck/task/x",
                &fixture.worktree.to_string_lossy(),
            ],
        );
        repo
    }

    async fn git_config_grants(fixture: &Fixture, xdg: &Path) -> Vec<PathBuf> {
        fixture
            .scope()
            .git_config_files(|key| match key {
                "HOME" => Some(fixture.home.clone().into_os_string()),
                "XDG_CONFIG_HOME" => Some(xdg.as_os_str().to_owned()),
                _ => None,
            })
            .await
    }

    #[tokio::test]
    async fn git_config_grants_follow_includes_and_named_files_but_not_secrets() {
        let fixture = Fixture::new();
        let xdg = fixture.root.join("xdg");
        link_task_worktree(&fixture);
        write(
            &fixture.home.join(".gitconfig"),
            "[includeIf \"gitdir:repo/\"]\n\tpath = ~/work.gitconfig\n[includeIf \"gitdir:elsewhere/\"]\n\tpath = ~/unused.gitconfig\n[include]\n\tpath = ~/.aws/config\n[core]\n\texcludesFile = ~/ignored-names\n\tattributesFile = ~/.ssh/attributes\n",
        );
        write(
            &fixture.home.join("work.gitconfig"),
            "[user]\n\temail = work@example.com\n",
        );
        write(
            &fixture.home.join("unused.gitconfig"),
            "[user]\n\temail = other@example.com\n",
        );
        write(
            &fixture.home.join(".aws/config"),
            "[default]\n\tregion = here\n",
        );
        write(&fixture.home.join("ignored-names"), "secret-notes.txt\n");
        write(&fixture.home.join(".ssh/attributes"), "* text\n");
        write(&xdg.join("git/config"), "[user]\n\tname = someone\n");
        write(&xdg.join("git/ignore"), "*.log\n");
        write(&xdg.join("git/attributes"), "* text\n");
        write(&xdg.join("git/credentials"), "https://u:t@example.com\n");

        let grants = git_config_grants(&fixture, &xdg).await;

        for granted in [
            fixture.home.join(".gitconfig"),
            fixture.home.join("work.gitconfig"),
            fixture.home.join("ignored-names"),
            xdg.join("git/config"),
            xdg.join("git/ignore"),
            xdg.join("git/attributes"),
        ] {
            assert!(grants.contains(&granted), "{granted:?} not in {grants:?}");
        }
        for refused in [
            fixture.home.join("unused.gitconfig"),
            fixture.home.join(".aws/config"),
            fixture.home.join(".ssh/attributes"),
            xdg.join("git/credentials"),
        ] {
            assert!(!grants.contains(&refused), "{refused:?} in {grants:?}");
        }
        let denied = fixture.scope().denied_paths();
        let home = fixture.home.canonicalize().expect("home");
        assert!(denied.contains(&home.join(".aws")));
        assert!(denied.contains(&home.join(".ssh")));
    }

    #[tokio::test]
    async fn git_config_grants_use_the_home_config_folder_when_xdg_is_empty() {
        let fixture = Fixture::new();
        let git = fixture.home.join(".config/git");
        write(&git.join("config"), "[user]\n\tname = someone\n");
        write(&git.join("ignore"), "*.log\n");

        let grants = git_config_grants(&fixture, Path::new("")).await;

        assert!(grants.contains(&git.join("config")), "{grants:?}");
        assert!(grants.contains(&git.join("ignore")), "{grants:?}");
    }

    #[tokio::test]
    async fn git_config_grants_keep_a_user_config_file_without_entries() {
        let fixture = Fixture::new();
        let xdg = fixture.root.join("xdg");
        write(&fixture.home.join(".gitconfig"), "# nothing set yet\n");
        write(&xdg.join("git/config"), "[user]\n\tname = someone\n");

        let grants = git_config_grants(&fixture, &xdg).await;

        assert!(
            grants.contains(&fixture.home.join(".gitconfig")),
            "{grants:?}"
        );
        assert!(grants.contains(&xdg.join("git/config")), "{grants:?}");
    }

    #[tokio::test]
    async fn git_config_grants_fall_back_to_the_default_files_when_git_fails() {
        let fixture = Fixture::new();
        let xdg = fixture.root.join("xdg");
        write(&fixture.home.join(".gitconfig"), "[broken\n");
        write(&xdg.join("git/config"), "[user]\n\tname = someone\n");

        assert_eq!(
            git_config_grants(&fixture, &xdg).await,
            vec![fixture.home.join(".gitconfig"), xdg.join("git/config")]
        );
    }

    #[tokio::test]
    async fn a_config_file_in_the_worktree_cannot_add_git_config_grants() {
        let fixture = Fixture::new();
        let repo = link_task_worktree(&fixture);
        let included = fixture.worktree.join(".gitconfig");
        run_git(
            &repo,
            &["config", "include.path", &included.to_string_lossy()],
        );
        write(
            &fixture.home.join(".gitconfig"),
            "[user]\n\tname = someone\n",
        );
        write(&fixture.home.join("private.txt"), "[private]\n\tkey = 1\n");
        write(&fixture.home.join("private-names"), "private\n");
        write(
            &included,
            "[include]\n\tpath = ~/private.txt\n[core]\n\texcludesFile = ~/private-names\n",
        );

        assert_eq!(
            git_config_grants(&fixture, &fixture.root.join("xdg")).await,
            vec![fixture.home.join(".gitconfig")]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_named_file_that_a_builder_can_replace_is_not_granted() {
        let fixture = Fixture::new();
        write(
            &fixture.home.join(".gitconfig"),
            "[core]\n\texcludesFile = names\n",
        );
        write(&fixture.home.join("private-names"), "private\n");
        std::os::unix::fs::symlink(
            fixture.home.join("private-names"),
            fixture.worktree.join("names"),
        )
        .expect("symlink");

        let grants = git_config_grants(&fixture, &fixture.root.join("xdg")).await;

        assert!(
            grants.iter().all(|path| !path.ends_with("names")),
            "{grants:?}"
        );
    }

    #[test]
    fn home_agent_credential_stores_are_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();
        let stores = vec![
            fixture.home.join(".codex/auth.json"),
            fixture.home.join(".claude/.credentials.json"),
            #[cfg(unix)]
            fixture.home.join(".local/share/devin/credentials.toml"),
        ];

        for store in stores {
            assert!(
                matches!(scope.classify(&store), (Access::Secret, _)),
                "{}",
                store.display()
            );
        }
    }

    #[test]
    fn agent_credential_stores_configured_inside_the_worktree_are_secret() {
        let fixture = Fixture::new();
        let cases: &[(&str, &str)] = &[
            ("CODEX_HOME", "auth.json"),
            ("CLAUDE_CONFIG_DIR", ".credentials.json"),
            #[cfg(unix)]
            ("XDG_DATA_HOME", "devin/credentials.toml"),
        ];
        for (key, file) in cases {
            let store = fixture.worktree.join(format!("{key}-config"));
            let credentials = store.join(file);
            std::fs::create_dir_all(credentials.parent().expect("parent")).expect("store");
            std::fs::write(&credentials, "token\n").expect("credentials");
            let scope = fixture.scope_with_env(key, &store);
            let relative = Path::new(&format!("{key}-config")).join(file);

            assert!(
                matches!(scope.classify(&relative), (Access::Secret, _)),
                "{key} relative"
            );
            assert!(
                matches!(scope.classify(&credentials), (Access::Secret, _)),
                "{key} absolute"
            );
            assert!(
                scope
                    .secret_store_within(&canonical(&fixture.worktree))
                    .is_some(),
                "{key} content search"
            );
        }
    }

    #[test]
    fn an_environment_secret_store_inside_the_worktree_keeps_plain_reads_inside() {
        let fixture = Fixture::new();
        let credentials = fixture.worktree.join("aws-credentials");
        std::fs::write(
            &credentials,
            "key
",
        )
        .expect("credentials");
        std::fs::write(
            fixture.worktree.join("notes.txt"),
            "notes
",
        )
        .expect("notes");
        let scope = fixture.scope_with_env("AWS_SHARED_CREDENTIALS_FILE", &credentials);

        assert!(matches!(
            scope.classify(Path::new("notes.txt")),
            (Access::Inside, _)
        ));
    }

    #[test]
    fn a_relative_environment_secret_store_value_resolves_against_the_worktree() {
        let fixture = Fixture::new();
        std::fs::write(
            fixture.worktree.join("creds"),
            "key
",
        )
        .expect("creds");
        let scope = fixture.scope_with_env("AWS_SHARED_CREDENTIALS_FILE", Path::new("creds"));

        assert!(matches!(
            scope.classify(Path::new("creds")),
            (Access::Secret, _)
        ));
        assert!(
            scope
                .secret_store_within(&canonical(&fixture.worktree))
                .is_some()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_relative_xdg_keychain_store_resolves_against_the_worktree() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.worktree.join("xdg/keyrings")).expect("keyrings");
        let scope = fixture.scope_with_env("XDG_DATA_HOME", Path::new("xdg"));

        assert!(matches!(
            scope.classify(Path::new("xdg/keyrings/login.keyring")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn an_empty_environment_override_is_ignored() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.worktree.join("src")).expect("src");
        std::fs::write(fixture.worktree.join("src/main.rs"), "fn main() {}\n").expect("main");
        for key in [
            "GH_CONFIG_DIR",
            "GLAB_CONFIG_DIR",
            "CLOUDSDK_CONFIG",
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AZURE_CONFIG_DIR",
            "NETRC",
            "NPM_CONFIG_USERCONFIG",
            "DOCKER_CONFIG",
            "XDG_CONFIG_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "APPDATA",
            "LOCALAPPDATA",
        ] {
            let scope = fixture.scope_with_env(key, Path::new(""));

            assert_eq!(
                scope.classify(Path::new("src/main.rs")),
                (
                    Access::Inside,
                    canonical(&fixture.worktree.join("src/main.rs"))
                ),
                "{key}"
            );
            assert_eq!(
                scope.secret_store_within(&canonical(&fixture.worktree)),
                None,
                "{key}"
            );
            assert_eq!(
                scope.configured_credential_within(&canonical(&fixture.worktree)),
                None,
                "{key}"
            );
        }
    }

    #[test]
    fn an_empty_home_is_treated_as_unset() {
        let fixture = Fixture::new();
        std::fs::write(fixture.worktree.join("file.txt"), "text\n").expect("file");
        let scope = ReadScope::new(
            &fixture.worktree,
            &fixture.data,
            Some(PathBuf::new()),
            |_| None,
        );

        assert_eq!(
            scope.classify(Path::new("file.txt")),
            (
                Access::Inside,
                canonical(&fixture.worktree.join("file.txt"))
            )
        );
        assert!(scope.has_unresolvable_tilde(Path::new("~/.ssh/id_rsa")));
    }

    #[test]
    fn a_relative_home_resolves_home_secret_stores_against_the_worktree() {
        let fixture = Fixture::new();
        let home = fixture.worktree.join("relhome");
        std::fs::create_dir_all(home.join(".ssh")).expect("ssh");
        std::fs::write(home.join(".ssh/id_rsa"), "key\n").expect("key");
        let scope = ReadScope::new(
            &fixture.worktree,
            &fixture.data,
            Some(PathBuf::from("relhome")),
            |_| None,
        );
        let key = canonical(&home.join(".ssh/id_rsa"));

        assert_eq!(
            scope.classify(Path::new("relhome/.ssh/id_rsa")),
            (Access::Secret, key.clone())
        );
        assert_eq!(
            scope.classify(Path::new("~/.ssh/id_rsa")),
            (Access::Secret, key.clone())
        );
        assert_eq!(scope.classify(&key), (Access::Secret, key));
        assert!(
            scope
                .secret_path_in_command("cat ~/.ssh/id_rsa", None)
                .is_some()
        );
        assert_eq!(
            scope.secret_store_within(&canonical(&fixture.worktree)),
            Some(canonical(&home.join(".ssh")))
        );
    }

    #[test]
    fn a_relative_home_does_not_resolve_against_the_process_directory() {
        let fixture = Fixture::new();
        let scope = ReadScope::new(
            &fixture.worktree,
            &fixture.data,
            Some(PathBuf::from("relhome")),
            |_| None,
        );
        let process_relative = std::env::current_dir()
            .expect("current dir")
            .join("relhome/.ssh/id_rsa");

        assert!(matches!(
            scope.classify(&process_relative),
            (Access::Outside, _)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_under_a_parent_symlinked_after_start_is_secret() {
        let fixture = Fixture::new();
        let scope = fixture.scope();
        let elsewhere = fixture.root.join("elsewhere/codex");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        std::os::unix::fs::symlink(&elsewhere, fixture.home.join(".codex")).expect("symlink");
        std::fs::write(elsewhere.join("auth.json"), "{}\n").expect("auth");
        let auth = canonical(&elsewhere.join("auth.json"));

        assert_eq!(
            scope.classify(&elsewhere.join("auth.json")),
            (Access::Secret, auth.clone())
        );
        assert_eq!(
            scope.classify(Path::new("~/.codex/auth.json")),
            (Access::Secret, auth)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_under_a_dangling_symlinked_parent_is_secret_once_the_target_exists() {
        let fixture = Fixture::new();
        let elsewhere = fixture.root.join("elsewhere/codex");
        std::os::unix::fs::symlink(&elsewhere, fixture.home.join(".codex")).expect("symlink");
        let scope = fixture.scope();
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        std::fs::write(elsewhere.join("auth.json"), "{}\n").expect("auth");

        assert_eq!(
            scope.classify(&elsewhere.join("auth.json")),
            (Access::Secret, canonical(&elsewhere.join("auth.json")))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_store_symlinked_into_the_worktree_after_start_is_reported_within_it() {
        let fixture = Fixture::new();
        let scope = fixture.scope();
        let store = fixture.worktree.join("codex");
        std::fs::create_dir_all(&store).expect("store");
        std::os::unix::fs::symlink(&store, fixture.home.join(".codex")).expect("symlink");

        assert!(
            scope
                .secret_store_within(&canonical(&fixture.worktree))
                .is_some()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_xdg_kwallet_store_is_secret() {
        let fixture = Fixture::new();
        let xdg = fixture.root.join("xdg");
        std::fs::create_dir_all(xdg.join("kwalletd")).expect("kwalletd");
        std::fs::write(xdg.join("kwalletd/kdewallet.kwl"), "wallet\n").expect("wallet");
        let scope = fixture.scope_with_env("XDG_DATA_HOME", &xdg);

        assert_eq!(
            scope.classify(&xdg.join("kwalletd/kdewallet.kwl")),
            (
                Access::Secret,
                canonical(&xdg.join("kwalletd/kdewallet.kwl"))
            )
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_relative_xdg_kwallet_store_resolves_against_the_worktree() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.worktree.join("xdg/kwalletd")).expect("kwalletd");
        let scope = fixture.scope_with_env("XDG_DATA_HOME", Path::new("xdg"));

        assert!(matches!(
            scope.classify(Path::new("xdg/kwalletd/kdewallet.kwl")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn a_plain_worktree_reports_no_secret_store_within() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert_eq!(
            scope.secret_store_within(&canonical(&fixture.worktree)),
            None
        );
    }

    #[test]
    fn an_environment_secret_store_at_the_worktree_root_is_secret() {
        let fixture = Fixture::new();
        std::fs::write(fixture.worktree.join("hosts.yml"), "token\n").expect("hosts");
        let scope = fixture.scope_with_env("GH_CONFIG_DIR", Path::new("."));

        assert!(matches!(
            scope.classify(Path::new("hosts.yml")),
            (Access::Secret, _)
        ));
        assert!(
            scope
                .secret_store_within(&canonical(&fixture.worktree))
                .is_some()
        );
        assert!(
            scope
                .secret_path_in_command("cat ./hosts.yml", None)
                .is_some()
        );
    }

    #[test]
    fn an_environment_secret_store_containing_the_worktree_is_secret() {
        let fixture = Fixture::new();
        std::fs::write(fixture.worktree.join("hosts.yml"), "token\n").expect("hosts");
        let scope = fixture.scope_with_env("GH_CONFIG_DIR", &fixture.root);

        assert!(matches!(
            scope.classify(Path::new("hosts.yml")),
            (Access::Secret, _)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_home_secret_store_is_reported_within_the_worktree() {
        let fixture = Fixture::new();
        let target = fixture.worktree.join("dotssh");
        std::fs::create_dir_all(&target).expect("target");
        std::os::unix::fs::symlink(&target, fixture.home.join(".ssh")).expect("ssh symlink");
        let scope = fixture.scope();

        assert!(
            scope
                .secret_store_within(&canonical(&fixture.worktree))
                .is_some()
        );
    }

    #[test]
    fn a_configured_store_is_reported_within_the_worktree() {
        let fixture = Fixture::new();
        let credentials = fixture.worktree.join("aws-credentials");
        std::fs::write(
            &credentials,
            "key
",
        )
        .expect("credentials");
        let scope = fixture.scope_with_env("AWS_SHARED_CREDENTIALS_FILE", &credentials);

        assert_eq!(
            scope.secret_store_within(&canonical(&fixture.worktree)),
            Some(canonical(&credentials))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_case_only_sibling_is_inside_only_when_it_is_the_same_file() {
        let fixture = Fixture::new();
        let base = fixture.root.join("case");
        let worktree = base.join("worktree");
        let sibling = base.join("WORKTREE");
        std::fs::create_dir_all(&worktree).expect("worktree");
        std::fs::create_dir_all(&sibling).expect("sibling");
        std::fs::write(
            sibling.join("file.txt"),
            "file
",
        )
        .expect("file");
        let scope = ReadScope::new(&worktree, &fixture.data, Some(fixture.home.clone()), |_| {
            None
        });
        let path = sibling.join("file.txt");
        let same_file = path.canonicalize().ok() == worktree.join("file.txt").canonicalize().ok();
        let expected = if same_file {
            Access::Inside
        } else {
            Access::Outside
        };

        assert!(matches!(scope.classify(&path), (access, _) if access == expected));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn a_nonexistent_path_with_a_parent_component_tail_is_outside() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new("missing/../file.txt")),
            (Access::Outside, _)
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_nonexistent_path_with_a_parent_component_tail_collapses_lexically_inside() {
        let fixture = Fixture::new();
        let scope = fixture.scope();
        let expected = canonical(&fixture.worktree).join("file.txt");

        assert_eq!(
            scope.classify(Path::new("missing/../file.txt")),
            (Access::Inside, expected)
        );
    }

    #[test]
    fn a_shell_command_after_cd_uses_the_changed_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("cd ~;cat .ssh/id_rsa", None)
                .is_some()
        );
        assert!(
            scope
                .secret_path_in_command("cd; cat .ssh/id_rsa", None)
                .is_some()
        );
        assert!(
            scope
                .secret_path_in_command("{ cd ~; cat .ssh/id_rsa; }", None)
                .is_some()
        );
    }

    #[test]
    fn a_shell_command_after_pushd_uses_the_changed_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("pushd ~ && cat .ssh/id_rsa", None)
                .is_some()
        );
    }

    #[test]
    fn a_shell_command_follows_relative_directory_changes() {
        let fixture = Fixture::new();
        std::fs::write(fixture.data.join("crewdeck.db"), "database\n").expect("database");
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("cd ..; cat ../crewdeck.db", None)
                .is_some()
        );
    }

    #[test]
    fn a_shell_command_tracks_cd_past_a_redirection() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("cd ~ 2>/dev/null; cat .ssh/id_rsa", None)
                .is_some()
        );
    }

    #[test]
    fn a_cd_word_used_as_an_argument_does_not_change_the_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("echo cd ~; cat .ssh/id_rsa", None)
                .is_none()
        );
    }

    #[test]
    fn the_current_users_tilde_name_resolves_to_home() {
        let fixture = Fixture::new();
        let scope = ReadScope::new(
            &fixture.worktree,
            &fixture.data,
            Some(fixture.home.clone()),
            |key| (key == "USER").then(|| OsString::from("mitu")),
        );

        assert!(
            scope
                .secret_path_in_command("cat ~mitu/.ssh/id_rsa", None)
                .is_some()
        );
        assert!(matches!(
            scope.classify(Path::new("~mitu/.ssh/id_rsa")),
            (Access::Secret, _)
        ));
    }

    #[test]
    fn another_users_tilde_name_is_unresolvable_and_not_secret_by_guess() {
        let fixture = Fixture::new();
        let scope = ReadScope::new(
            &fixture.worktree,
            &fixture.data,
            Some(fixture.home.clone()),
            |key| (key == "USER").then(|| OsString::from("mitu")),
        );

        assert!(matches!(
            scope.classify(Path::new("~other/.ssh/id_rsa")),
            (Access::Outside, _)
        ));
        assert!(
            scope
                .secret_path_in_command("cat ~other/.ssh/id_rsa", None)
                .is_none()
        );
    }

    #[test]
    fn a_tilde_path_without_a_home_is_outside_instead_of_worktree_relative() {
        let fixture = Fixture::new();
        let scope = ReadScope::new(&fixture.worktree, &fixture.data, None, |_| None);

        assert!(matches!(
            scope.classify(Path::new("~/.ssh/id_rsa")),
            (Access::Outside, _)
        ));
    }

    #[test]
    fn shell_cd_option_forms_still_track_the_changed_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for command in [
            "cd -P ~; cat .ssh/id_rsa",
            "cd -L -- ~; cat .ssh/id_rsa",
            "pushd -P ~ && cat .ssh/id_rsa",
        ] {
            assert!(
                scope.secret_path_in_command(command, None).is_some(),
                "{command}"
            );
        }
    }

    #[test]
    fn a_shell_command_in_a_secret_directory_sees_bare_file_names() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("cd ~; cd .ssh; cat id_rsa", None)
                .is_some()
        );
        assert!(
            scope
                .secret_path_in_command("cat id_rsa", Some(&fixture.home.join(".ssh")))
                .is_some()
        );
    }

    #[test]
    fn shell_cd_back_returns_to_the_previous_directory() {
        let fixture = Fixture::new();
        let elsewhere = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        let scope = fixture.scope();
        let command = format!(
            "cd ~; cd {}; cd -; cat .ssh/id_rsa",
            shell_words::quote(&elsewhere.to_string_lossy())
        );

        assert!(scope.secret_path_in_command(&command, None).is_some());
    }

    #[test]
    fn shell_popd_returns_to_the_pushed_directory() {
        let fixture = Fixture::new();
        let elsewhere = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        let scope = fixture.scope();
        let command = format!(
            "pushd ~; pushd {}; popd; cat .ssh/id_rsa",
            shell_words::quote(&elsewhere.to_string_lossy())
        );

        assert!(scope.secret_path_in_command(&command, None).is_some());
    }

    #[test]
    fn shell_bare_pushd_swaps_with_the_pushed_directory() {
        let fixture = Fixture::new();
        let elsewhere = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        let scope = fixture.scope();
        let command = format!(
            "pushd ~; pushd {}; pushd; cat .ssh/id_rsa",
            shell_words::quote(&elsewhere.to_string_lossy())
        );

        assert!(scope.secret_path_in_command(&command, None).is_some());
    }

    #[test]
    fn nested_shell_commands_are_scanned_with_their_own_directory_state() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        for command in [
            "sh -c 'cat ~/.ssh/id_rsa'",
            "bash -c 'cd ~; cat .ssh/id_rsa'",
            "/bin/sh -xc 'cat ~/.ssh/id_rsa'",
            "zsh -o pipefail -c 'cd ~; cat .ssh/id_rsa'",
        ] {
            assert!(
                scope.secret_path_in_command(command, None).is_some(),
                "{command}"
            );
        }
    }

    #[test]
    fn a_nested_subshell_directory_change_does_not_change_the_outer_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("sh -c 'cd ~'; cat .ssh/id_rsa", None)
                .is_none()
        );
    }

    #[test]
    fn an_evaluated_command_changes_the_outer_directory() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(
            scope
                .secret_path_in_command("eval 'cd ~'; cat .ssh/id_rsa", None)
                .is_some()
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_cd_double_dash_accepts_a_hyphenated_directory() {
        let fixture = Fixture::new();
        std::fs::create_dir_all(fixture.home.join(".ssh")).expect("ssh");
        let elsewhere = fixture.root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).expect("elsewhere");
        std::os::unix::fs::symlink(fixture.home.join(".ssh"), elsewhere.join("-dir"))
            .expect("directory symlink");
        let scope = fixture.scope();
        let command = format!(
            "cd {}; cd -- -dir; cat id_rsa",
            shell_words::quote(&elsewhere.to_string_lossy())
        );

        assert!(scope.secret_path_in_command(&command, None).is_some());
    }
}

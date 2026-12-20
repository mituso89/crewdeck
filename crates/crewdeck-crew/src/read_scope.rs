use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Inside,
    Secret,
    Outside,
}

pub(crate) struct ReadScope {
    pub(crate) worktree: PathBuf,
    home: Option<PathBuf>,
    secrets: Vec<PathBuf>,
}

impl ReadScope {
    pub(crate) fn new(
        worktree: &Path,
        data_dir: &Path,
        home: Option<PathBuf>,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Self {
        let mut secrets = Vec::new();
        if let Some(home) = &home {
            for relative in [
                ".ssh",
                ".aws",
                ".config/gh",
                ".config/gcloud",
                ".azure",
                ".docker/config.json",
                ".netrc",
                "_netrc",
                ".git-credentials",
                ".npmrc",
                ".pypirc",
            ] {
                push_secret(&mut secrets, home.join(relative));
            }
        }
        push_secret(&mut secrets, data_dir.to_path_buf());
        for key in [
            "GH_CONFIG_DIR",
            "CLOUDSDK_CONFIG",
            "AWS_CONFIG_FILE",
            "AWS_SHARED_CREDENTIALS_FILE",
            "AZURE_CONFIG_DIR",
            "NETRC",
            "NPM_CONFIG_USERCONFIG",
        ] {
            if let Some(path) = env(key) {
                push_secret(&mut secrets, PathBuf::from(path));
            }
        }
        if let Some(path) = env("DOCKER_CONFIG") {
            push_secret(&mut secrets, PathBuf::from(path).join("config.json"));
        }
        if let Some(path) = env("XDG_CONFIG_HOME") {
            let config = PathBuf::from(path);
            push_secret(&mut secrets, config.join("gh"));
            push_secret(&mut secrets, config.join("gcloud"));
        }
        add_keychain_secrets(&mut secrets, home.as_deref(), &env);
        let worktree = worktree
            .canonicalize()
            .unwrap_or_else(|_| worktree.to_path_buf());
        Self {
            worktree,
            home,
            secrets,
        }
    }

    pub(crate) fn for_builder(worktree: &Path, data_dir: &Path) -> Self {
        Self::new(worktree, data_dir, dirs::home_dir(), |key| {
            std::env::var_os(key)
        })
    }

    fn resolve_in(&self, base: &Path, raw: &Path) -> Option<PathBuf> {
        let candidate = self.absolutize_in(base, raw);
        if let Ok(canonical) = candidate.canonicalize() {
            return Some(canonical);
        }
        canonicalize_lenient(&candidate)
    }

    pub(crate) fn classify(&self, raw: &Path) -> (Access, PathBuf) {
        self.classify_in(&self.worktree, raw)
    }

    fn classify_in(&self, base: &Path, raw: &Path) -> (Access, PathBuf) {
        let resolved = self.resolve_in(base, raw);
        let shown = resolved
            .clone()
            .unwrap_or_else(|| self.absolutize_in(base, raw));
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
        if resolved.starts_with(&self.worktree) {
            return (Access::Inside, shown);
        }
        if self
            .secrets
            .iter()
            .any(|secret| within_secret(&resolved, secret))
        {
            return (Access::Secret, shown);
        }
        (Access::Outside, shown)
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
        let expanded = expand_command_home(command, self.home.as_deref());
        let mut tokens = shell_words::split(&expanded).unwrap_or_default();
        for token in expanded.split_whitespace() {
            if !tokens.iter().any(|seen| seen == token) {
                tokens.push(token.to_owned());
            }
        }
        for token in &tokens {
            for fragment in command_path_fragments(token) {
                if !command_path_like(fragment) {
                    continue;
                }
                let (access, path) = self.classify_in(&base, Path::new(fragment));
                if access == Access::Secret {
                    return Some(path);
                }
            }
        }
        None
    }

    fn absolutize_in(&self, base: &Path, raw: &Path) -> PathBuf {
        let expanded = expand_home(raw, self.home.as_deref());
        if expanded.is_absolute() {
            expanded
        } else {
            base.join(expanded)
        }
    }
}

fn push_secret(secrets: &mut Vec<PathBuf>, path: PathBuf) {
    let canonical = path
        .canonicalize()
        .ok()
        .filter(|canonical| *canonical != path);
    secrets.push(path);
    if let Some(canonical) = canonical {
        secrets.push(canonical);
    }
}

#[cfg(target_os = "linux")]
fn add_keychain_secrets(
    secrets: &mut Vec<PathBuf>,
    home: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
) {
    if let Some(home) = home {
        push_secret(secrets, home.join(".local/share/keyrings"));
        push_secret(secrets, home.join(".local/share/kwalletd"));
    }
    if let Some(path) = env("XDG_DATA_HOME") {
        push_secret(secrets, PathBuf::from(path).join("keyrings"));
    }
}

#[cfg(target_os = "macos")]
fn add_keychain_secrets(
    secrets: &mut Vec<PathBuf>,
    home: Option<&Path>,
    _env: &impl Fn(&str) -> Option<OsString>,
) {
    if let Some(home) = home {
        push_secret(secrets, home.join("Library/Keychains"));
    }
    push_secret(secrets, PathBuf::from("/Library/Keychains"));
}

#[cfg(target_os = "windows")]
fn add_keychain_secrets(
    secrets: &mut Vec<PathBuf>,
    _home: Option<&Path>,
    env: &impl Fn(&str) -> Option<OsString>,
) {
    if let Some(appdata) = env("APPDATA") {
        let appdata = PathBuf::from(appdata);
        push_secret(secrets, appdata.join("Microsoft/Credentials"));
        push_secret(secrets, appdata.join("Microsoft/Protect"));
        push_secret(secrets, appdata.join("GitHub CLI"));
        push_secret(secrets, appdata.join("gcloud"));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        push_secret(secrets, local.join("Microsoft/Credentials"));
        push_secret(secrets, local.join("Microsoft/Vault"));
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn add_keychain_secrets(
    _secrets: &mut Vec<PathBuf>,
    _home: Option<&Path>,
    _env: &impl Fn(&str) -> Option<OsString>,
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

fn expand_home(raw: &Path, home: Option<&Path>) -> PathBuf {
    let is_home = raw
        .components()
        .next()
        .is_some_and(|component| component == Component::Normal(std::ffi::OsStr::new("~")));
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

    use super::{Access, ReadScope};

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

    #[test]
    fn a_nonexistent_path_with_a_parent_component_tail_is_outside() {
        let fixture = Fixture::new();
        let scope = fixture.scope();

        assert!(matches!(
            scope.classify(Path::new("missing/../file.txt")),
            (Access::Outside, _)
        ));
    }
}

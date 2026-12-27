use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tempfile::TempDir;

use crate::Result;
use crate::guard::Setting;
use crate::settings::is_include;

const FOLDER: &str = "git-settings";
const SHARED_FILES: [&str; 3] = ["HEAD", "packed-refs", "shallow"];
const END_WAIT: Duration = Duration::from_secs(5);
const END_POLL: Duration = Duration::from_millis(20);

static IN_USE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn in_use() -> MutexGuard<'static, Vec<PathBuf>> {
    IN_USE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn folder_beside(worktrees: &Path) -> std::io::Result<PathBuf> {
    Ok(std::path::absolute(worktrees)?.with_file_name(FOLDER))
}

struct InUse(PathBuf);

impl Drop for InUse {
    fn drop(&mut self) {
        in_use().retain(|folder| folder != &self.0);
    }
}

pub(crate) struct CheckedSettings {
    folder: TempDir,
    _in_use: InUse,
}

impl CheckedSettings {
    pub(crate) fn write(worktrees: &Path, git_data: &Path, settings: &[Setting]) -> Result<Self> {
        let parent = folder_beside(worktrees)?;
        let checked = Self::reserve(&parent).and_then(|checked| {
            checked.fill(git_data, settings)?;
            Ok(checked)
        });
        checked.map_err(|error| {
            let parent = parent.display();
            let text = format!("could not copy the Git settings into `{parent}`: {error}");
            std::io::Error::new(error.kind(), text).into()
        })
    }

    fn fill(&self, git_data: &Path, settings: &[Setting]) -> std::io::Result<()> {
        let own = self.git_data();
        std::fs::create_dir(&own)?;
        std::fs::create_dir_all(git_data.join("logs"))?;
        for entry in std::fs::read_dir(git_data)? {
            let entry = entry?;
            if entry.path().is_dir() {
                link_folder(&entry.path(), &own.join(entry.file_name()))?;
            }
        }
        for name in SHARED_FILES {
            share_file(&git_data.join(name), &own.join(name))?;
        }
        std::fs::write(own.join("config"), text(settings, false))?;
        std::fs::write(self.of_user(), text(settings, true))
    }

    fn reserve(parent: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        let mut in_use = in_use();
        let folder = tempfile::Builder::new().prefix("git-").tempdir_in(parent)?;
        let path = folder.path().to_path_buf();
        in_use.push(path.clone());
        Ok(Self {
            folder,
            _in_use: InUse(path),
        })
    }

    fn git_data(&self) -> PathBuf {
        self.folder.path().join("common")
    }

    fn of_user(&self) -> PathBuf {
        self.folder.path().join("user")
    }

    pub(crate) fn environment(&self) -> [(String, OsString); 3] {
        [
            ("GIT_COMMON_DIR".to_owned(), self.git_data().into()),
            ("GIT_CONFIG_GLOBAL".to_owned(), self.of_user().into()),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".into()),
        ]
    }
}

pub fn remove_unused_settings(worktrees: &Path) -> Result<()> {
    let folder = folder_beside(worktrees)?;
    let in_use = in_use();
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut failure = None;
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && !in_use.contains(&entry.path())
            && let Err(error) = std::fs::remove_dir_all(entry.path())
        {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), |error| Err(error.into()))
}

pub async fn end_checked_calls(worktrees: &Path) {
    let Ok(folder) = folder_beside(worktrees) else {
        return;
    };
    let ended = async {
        while in_use().iter().any(|used| used.starts_with(&folder)) {
            tokio::time::sleep(END_POLL).await;
        }
    };
    let _ = tokio::time::timeout(END_WAIT, ended).await;
}

#[cfg(unix)]
fn link_folder(folder: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(folder, link)
}

#[cfg(windows)]
fn link_folder(folder: &Path, link: &Path) -> std::io::Result<()> {
    junction::create(folder, link)
}

#[cfg(unix)]
fn share_file(file: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(file, link)
}

#[cfg(windows)]
fn share_file(file: &Path, copy: &Path) -> std::io::Result<()> {
    match std::fs::copy(file, copy) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn text(settings: &[Setting], of_user: bool) -> Vec<u8> {
    settings
        .iter()
        .filter(|setting| setting.of_user == of_user)
        .filter(|setting| !is_include(&setting.key) && setting.key != "extensions.worktreeconfig")
        .flat_map(|setting| written(&setting.entry))
        .collect()
}

fn written(entry: &[u8]) -> Vec<u8> {
    let (key, value) = split_at(entry, |entry| entry.iter().position(|byte| *byte == b'\n'));
    let (section, rest) = split_at(key, |key| key.iter().position(|byte| *byte == b'.'));
    let (first, last) = split_at(rest.unwrap_or_default(), |rest| {
        rest.iter().rposition(|byte| *byte == b'.')
    });
    let mut text = [b"[", section].concat();
    let name = match last {
        Some(name) => {
            text.extend(b" \"");
            text.extend(quoted(first));
            text.push(b'"');
            name
        }
        None => first,
    };
    text.extend(b"]\n\t");
    text.extend(name);
    if let Some(value) = value {
        text.extend(b" = \"");
        text.extend(quoted(value));
        text.push(b'"');
    }
    text.push(b'\n');
    text
}

fn split_at(text: &[u8], place: impl FnOnce(&[u8]) -> Option<usize>) -> (&[u8], Option<&[u8]>) {
    match place(text) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    }
}

fn quoted(text: &[u8]) -> Vec<u8> {
    text.iter()
        .flat_map(|byte| match byte {
            b'\\' => b"\\\\".to_vec(),
            b'"' => b"\\\"".to_vec(),
            b'\n' => b"\\n".to_vec(),
            other => vec![*other],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{CheckedSettings, folder_beside, remove_unused_settings};
    use crate::guard::{Setting, configured};
    use crate::process::{HeldFolder, Place};

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "{args:?}");
    }

    struct Project {
        temp: tempfile::TempDir,
        repo: PathBuf,
        worktrees: PathBuf,
    }

    fn project() -> Project {
        let temp = tempfile::tempdir().expect("folder");
        let repo = temp.path().join("it's a project");
        std::fs::create_dir(&repo).expect("project");
        git(&repo, &["init", "-q", "-b", "main"]);
        let worktrees = temp.path().join("crewdeck data").join("worktrees");
        Project {
            temp,
            repo,
            worktrees,
        }
    }

    fn entries(settings: &[Setting]) -> Vec<(bool, String)> {
        settings
            .iter()
            .filter(|setting| {
                setting.key != "include.path" && setting.key != "extensions.worktreeconfig"
            })
            .map(|setting| {
                let entry = setting.entry.escape_ascii().to_string();
                (setting.of_user, entry)
            })
            .collect()
    }

    #[tokio::test]
    async fn git_reads_the_checked_settings_and_nothing_that_comes_later() {
        let Project {
            temp,
            repo,
            worktrees,
        } = project();
        for (key, value) in [
            ("alias.a", "say \"x\" \\ y # not ; a comment"),
            ("alias.b", "  spaces around  "),
            ("alias.c", "two\nlines\tand a tab"),
            ("alias.d", "ends with a backslash \\"),
            ("alias.e", "carriage \r return\r"),
            ("alias.empty", ""),
            ("color.UPPER [x] \"q\".Sub\\y.meta", "red"),
            ("extensions.worktreeConfig", "true"),
        ] {
            git(&repo, &["config", key, value]);
        }
        git(&repo, &["config", "--worktree", "alias.own", "own"]);
        std::fs::write(temp.path().join("more"), b"[user]\n\tname = \xdcni\n").expect("file");
        let config = repo.join(".git/config");
        let text = std::fs::read_to_string(&config).expect("settings")
            + "[core]\n\tpreloadIndex\n[include]\n\tpath = ../../more\n[alias]\n\ta = second\n";
        std::fs::write(&config, &text).expect("settings");
        let place = Place::trusted(&repo);
        let checked = configured(&place, false).await.expect("settings");
        assert!(
            entries(&checked)
                .iter()
                .any(|(_, entry)| entry.starts_with(r"user.name\n\xdc")),
            "{:?}",
            entries(&checked)
        );

        let git_data = repo.join(".git");
        let copy = CheckedSettings::write(&worktrees, &git_data, &checked).expect("copy");
        std::fs::write(&config, text + "[filter \"late\"]\n\tclean = late\n").expect("settings");
        git(
            &repo,
            &["config", "--worktree", "filter.late.smudge", "late"],
        );
        let held = HeldFolder::open(&repo).expect("folder");
        let place = Place::linked(held, git_data.clone(), git_data).with_checked_settings(copy);

        let read = configured(&place, false).await.expect("settings");
        assert_eq!(entries(&read), entries(&checked));
    }

    #[test]
    fn a_copy_shares_the_git_data_and_removing_it_leaves_them() {
        let Project {
            temp: _temp,
            repo,
            worktrees,
        } = project();
        let git_data = repo.join(".git");
        std::fs::write(git_data.join("packed-refs"), "# pack-refs with:\n").expect("file");
        let object = git_data.join("objects/info/kept");
        std::fs::write(&object, "kept").expect("file");

        let copy = CheckedSettings::write(&worktrees, &git_data, &[]).expect("copy");
        let own = copy.git_data();
        std::fs::write(own.join("logs/new"), "new").expect("file");

        assert_eq!(
            std::fs::read_to_string(own.join("objects/info/kept")).expect("file"),
            "kept"
        );
        assert_eq!(
            std::fs::read_to_string(own.join("packed-refs")).expect("file"),
            "# pack-refs with:\n"
        );
        assert!(!own.join("description").exists());
        #[cfg(windows)]
        {
            assert!(junction::exists(own.join("objects")).expect("link"));
            let shared = std::fs::symlink_metadata(own.join("packed-refs")).expect("file");
            assert!(shared.is_file());
        }
        drop(copy);
        assert!(!own.exists());
        assert!(object.exists());
        assert_eq!(
            std::fs::read_to_string(git_data.join("logs/new")).expect("file"),
            "new"
        );
    }

    #[test]
    fn a_start_removes_only_copies_that_no_call_uses() {
        let Project {
            temp: _temp,
            repo,
            worktrees,
        } = project();
        remove_unused_settings(&worktrees).expect("nothing to remove");
        let git_data = repo.join(".git");
        let write = || CheckedSettings::write(&worktrees, &git_data, &[]).expect("copy");
        let used = write();
        let left = write();
        let left_path = left.folder.path().to_path_buf();
        let CheckedSettings { folder, _in_use } = left;
        let _ = folder.keep();
        drop(_in_use);

        remove_unused_settings(&worktrees).expect("removed");

        assert!(!left_path.exists());
        assert!(used.git_data().join("objects").is_dir());
        assert!(git_data.join("objects/info").is_dir());
        let parent = folder_beside(&worktrees).expect("folder");
        assert_eq!(std::fs::read_dir(parent).expect("folder").count(), 1);
    }
}

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const RECORD_FILE: &str = "claude-folder.txt";
const PROJECTS_DIR: &str = "projects";
const TOOL_RESULTS_DIR: &str = "tool-results";
const LONGEST_PLAIN_NAME: usize = 200;
const CLAUDE_EXIT_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 2 } else { 0 });
const CLAUDE_EXIT_POLL: Duration = Duration::from_millis(50);
const HOME_KEY: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

pub(crate) async fn record_claude_folder(
    env: &BTreeMap<String, String>,
    cwd: &Path,
    state_dir: &Path,
) -> Result<()> {
    let Some(folder) = claude_folder(env, cwd) else {
        return Ok(());
    };
    let record = state_dir.join(RECORD_FILE);
    blocking(move || match folder.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => match folder.to_str() {
            Some(folder) => std::fs::write(record, folder),
            None => Ok(()),
        },
        Err(error) => Err(error),
        Ok(_) => Ok(()),
    })
    .await
}

pub async fn remove_claude_leftovers(cwd: &Path, state_dir: &Path) -> Result<()> {
    remove_after(CLAUDE_EXIT_WAIT, cwd, state_dir).await
}

async fn remove_after(wait: Duration, cwd: &Path, state_dir: &Path) -> Result<()> {
    let name = folder_name(cwd);
    let record = state_dir.join(RECORD_FILE);
    blocking(move || {
        let folder = match std::fs::read_to_string(record) {
            Ok(folder) => PathBuf::from(folder),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let expected =
            name.is_some_and(|name| folder.ends_with(Path::new(PROJECTS_DIR).join(name)));
        if !expected {
            return Err(unclear(
                "the recorded path is not the folder of this session",
            ));
        }
        let deadline = Instant::now() + wait;
        while !remove_empty(&folder)? {
            if Instant::now() >= deadline {
                return remove_tool_results(&folder);
            }
            std::thread::sleep(CLAUDE_EXIT_POLL);
        }
        Ok(())
    })
    .await
}

fn remove_empty(folder: &Path) -> Result<bool> {
    let removed = require_own_dir(folder).and_then(|()| std::fs::remove_dir(folder));
    match removed {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(true),
        Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => Ok(false),
        Err(error) => Err(error),
    }
}

fn remove_tool_results(folder: &Path) -> Result<()> {
    let mut files = Vec::new();
    let mut dirs = vec![folder.to_path_buf()];
    for session in std::fs::read_dir(folder)? {
        let session = session?;
        if !session.file_name().to_str().is_some_and(is_session_id) {
            return Err(unclear("it holds something else than a session folder"));
        }
        require_own_dir(&session.path())?;
        dirs.push(session.path());
        for results in std::fs::read_dir(session.path())? {
            let results = results?;
            if results.file_name() != TOOL_RESULTS_DIR {
                return Err(unclear("a session folder holds more than tool results"));
            }
            require_own_dir(&results.path())?;
            dirs.push(results.path());
            for file in std::fs::read_dir(results.path())? {
                let file = file?;
                let is_text = file.path().extension().is_some_and(|end| end == "txt");
                if !is_text || !file.file_type()?.is_file() {
                    return Err(unclear("a file is not a saved tool result"));
                }
                files.push(file.path());
            }
        }
    }
    for file in files {
        std::fs::remove_file(file)?;
    }
    for dir in dirs.iter().rev() {
        std::fs::remove_dir(dir)?;
    }
    Ok(())
}

fn require_own_dir(path: &Path) -> Result<()> {
    if path.symlink_metadata()?.is_dir() && path.canonicalize()? == path {
        Ok(())
    } else {
        Err(unclear("a link or a file is in the place of a folder"))
    }
}

fn unclear(reason: &str) -> Error {
    Error::new(ErrorKind::InvalidData, reason)
}

fn claude_folder(env: &BTreeMap<String, String>, cwd: &Path) -> Option<PathBuf> {
    let value = |key: &str| {
        env.get(key)
            .map(OsString::from)
            .or_else(|| std::env::var_os(key))
    };
    let config = match value("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(value(HOME_KEY)?).join(".claude"),
    };
    if !config.is_absolute() {
        return None;
    }
    let config = config.canonicalize().ok()?;
    Some(config.join(PROJECTS_DIR).join(folder_name(cwd)?))
}

fn folder_name(cwd: &Path) -> Option<String> {
    let name = cwd
        .to_str()?
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect::<String>();
    (!name.is_empty() && name.len() <= LONGEST_PLAIN_NAME).then_some(name)
}

fn is_session_id(name: &str) -> bool {
    name.len() == 36
        && name.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

async fn blocking(work: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Error::other)?
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{claude_folder, folder_name, record_claude_folder, remove_after};

    const SESSION: &str = "7176963d-3183-4d73-9c05-5e849a2367b2";

    struct Claude {
        _temp: tempfile::TempDir,
        root: PathBuf,
        cwd: PathBuf,
        env: BTreeMap<String, String>,
    }

    impl Claude {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().canonicalize().unwrap();
            let cwd = root.join("crewdeck-review-1");
            std::fs::create_dir(&cwd).unwrap();
            std::fs::create_dir_all(root.join("config/projects")).unwrap();
            let env = BTreeMap::from([(
                "CLAUDE_CONFIG_DIR".to_owned(),
                root.join("config").to_str().unwrap().to_owned(),
            )]);
            Self {
                _temp: temp,
                root,
                cwd,
                env,
            }
        }

        fn folder(&self) -> PathBuf {
            self.root
                .join("config/projects")
                .join(folder_name(&self.cwd).unwrap())
        }

        async fn record(&self) {
            record_claude_folder(&self.env, &self.cwd, &self.cwd)
                .await
                .unwrap();
        }

        async fn remove(&self) -> std::io::Result<()> {
            remove_after(Duration::ZERO, &self.cwd, &self.cwd).await
        }
    }

    fn save_tool_result(folder: &Path) -> PathBuf {
        let results = folder.join(SESSION).join("tool-results");
        std::fs::create_dir_all(&results).unwrap();
        let file = results.join("toolu_1.txt");
        std::fs::write(&file, "big").unwrap();
        file
    }

    #[test]
    fn a_folder_name_replaces_everything_but_ascii_letters_and_digits() {
        for (cwd, name) in [
            ("/tmp/crewdeck-review-0a1B", "-tmp-crewdeck-review-0a1B"),
            ("/tmp/a.b_c d", "-tmp-a-b-c-d"),
            ("/tmp/\u{e9}-\u{fc}", "-tmp----"),
            ("/tmp/emoji-\u{1f600}-x", "-tmp-emoji----x"),
        ] {
            assert_eq!(folder_name(Path::new(cwd)).as_deref(), Some(name));
        }
    }

    #[test]
    fn a_folder_name_that_claude_would_shorten_is_unknown() {
        let name = |length: usize| folder_name(Path::new(&format!("/{}", "r".repeat(length - 1))));
        assert_eq!(name(200).map(|name| name.len()), Some(200));
        assert_eq!(name(201), None);
    }

    #[test]
    fn the_config_folder_is_the_variable_or_the_home_folder() {
        let claude = Claude::new();
        assert_eq!(
            claude_folder(&claude.env, &claude.cwd),
            Some(claude.folder())
        );
        let home = claude.root.join("home");
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let env = |config: &str| {
            BTreeMap::from([
                (
                    super::HOME_KEY.to_owned(),
                    home.to_str().unwrap().to_owned(),
                ),
                ("CLAUDE_CONFIG_DIR".to_owned(), config.to_owned()),
            ])
        };
        assert_eq!(claude_folder(&env("relative"), &claude.cwd), None);
        assert_eq!(claude_folder(&env(""), &claude.cwd), None);
        if std::env::var_os("CLAUDE_CONFIG_DIR").is_none() {
            let mut env = env("");
            env.remove("CLAUDE_CONFIG_DIR");
            assert_eq!(
                claude_folder(&env, &claude.cwd),
                Some(
                    home.join(".claude/projects")
                        .join(folder_name(&claude.cwd).unwrap())
                )
            );
        }
    }

    #[tokio::test]
    async fn saved_tool_results_go_and_a_folder_with_a_close_name_stays() {
        let claude = Claude::new();
        claude.record().await;
        save_tool_result(&claude.folder());
        let name = folder_name(&claude.cwd).unwrap();
        let others = [format!("{name}0"), name[..name.len() - 1].to_owned()]
            .map(|other| save_tool_result(&claude.folder().with_file_name(other)));
        claude.remove().await.unwrap();
        assert!(!claude.folder().exists());
        assert!(others.iter().all(|other| other.is_file()));
        claude.remove().await.unwrap();
    }

    #[tokio::test]
    async fn the_empty_folder_goes_once_claude_has_removed_its_own_files() {
        let claude = Claude::new();
        claude.record().await;
        save_tool_result(&claude.folder());
        let session = claude.folder().join(SESSION);
        let exiting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            std::fs::remove_dir_all(session).unwrap();
        });
        remove_after(Duration::from_secs(10), &claude.cwd, &claude.cwd)
            .await
            .unwrap();
        exiting.join().unwrap();
        assert!(!claude.folder().exists());
    }

    #[tokio::test]
    async fn a_folder_that_existed_before_the_session_stays() {
        let claude = Claude::new();
        let file = save_tool_result(&claude.folder());
        claude.record().await;
        claude.remove().await.unwrap();
        assert!(file.is_file());
    }

    #[tokio::test]
    async fn anything_that_is_not_a_saved_tool_result_keeps_the_whole_folder() {
        for extra in [
            "notes.txt".to_owned(),
            format!("{SESSION}.jsonl"),
            "memory/MEMORY.md".to_owned(),
            format!("{SESSION}/notes.txt"),
            format!("{SESSION}/tool-results/notes.md"),
            format!("{SESSION}/tool-results/deep/notes.txt"),
            "not-a-session/tool-results/notes.txt".to_owned(),
        ] {
            let claude = Claude::new();
            claude.record().await;
            let saved = save_tool_result(&claude.folder());
            let extra = claude.folder().join(extra);
            std::fs::create_dir_all(extra.parent().unwrap()).unwrap();
            std::fs::write(&extra, "mine").unwrap();
            assert!(claude.remove().await.is_err(), "{extra:?}");
            assert!(saved.is_file() && extra.is_file(), "{extra:?}");
        }
    }

    #[tokio::test]
    async fn a_record_that_names_another_folder_removes_nothing() {
        let claude = Claude::new();
        claude.record().await;
        for other in [
            claude.folder().with_file_name("-home-me-work"),
            claude
                .root
                .join("elsewhere")
                .join(folder_name(&claude.cwd).unwrap()),
        ] {
            let file = save_tool_result(&other);
            std::fs::write(claude.cwd.join(super::RECORD_FILE), other.to_str().unwrap()).unwrap();
            assert!(claude.remove().await.is_err());
            assert!(file.is_file());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_anywhere_on_the_way_is_not_followed() {
        use std::os::unix::fs::symlink;

        let session = Path::new(SESSION);
        for linked in [
            PathBuf::new(),
            session.to_path_buf(),
            session.join("tool-results"),
            session.join("tool-results/toolu_1.txt"),
        ] {
            let claude = Claude::new();
            claude.record().await;
            let outside = claude.root.join("outside");
            save_tool_result(&outside);
            let link = claude.folder().join(&linked);
            let link = link.components().collect::<PathBuf>();
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            symlink(outside.join(&linked), &link).unwrap();
            assert!(claude.remove().await.is_err(), "{linked:?}");
            assert!(link.is_symlink(), "{linked:?}");
            assert!(
                outside
                    .join(session)
                    .join("tool-results/toolu_1.txt")
                    .is_file()
            );
        }
        let claude = Claude::new();
        claude.record().await;
        let moved = claude.root.join("moved");
        std::fs::rename(claude.root.join("config/projects"), &moved).unwrap();
        symlink(&moved, claude.root.join("config/projects")).unwrap();
        let file = save_tool_result(&claude.folder());
        assert!(claude.remove().await.is_err());
        assert!(file.is_file());
    }
}

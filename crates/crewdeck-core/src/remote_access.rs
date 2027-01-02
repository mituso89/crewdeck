use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crewdeck_types::CommandError;
use serde::Deserialize;

use crate::wsl::{LocateWindowsProgram, ask_windows, find_powershell};

#[cfg(target_os = "linux")]
const POLICY_FILE: Option<&str> = Some("/etc/crewdeck/policy.json");
#[cfg(target_os = "macos")]
const POLICY_FILE: Option<&str> = Some("/Library/Application Support/crewdeck/policy.json");
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const POLICY_FILE: Option<&str> = None;

const MORE_POLICY_VAR: &str = "CREWDECK_TEST_POLICY_FILE";
const WINDOWS_PLACE: &str = r"HKEY_LOCAL_MACHINE\SOFTWARE\Policies\crewdeck";
const WINDOWS_SCRIPT: &str = include_str!("remote_access.ps1");
const WINDOWS_LIMIT: Duration = Duration::from_secs(20);
const WINDOWS_ANSWER_KEPT: Duration = Duration::from_mins(5);
const WINDOWS_SILENCE_KEPT: Duration = Duration::from_secs(30);
const WAITS_BEFORE_ASKING_AGAIN: [Duration; 2] =
    [Duration::from_millis(200), Duration::from_secs(1)];
const EXIT_NOT_READABLE: i32 = 42;
const LOOK_EVERY: Duration = Duration::from_secs(10);
const QUICK_LOOK_EVERY: Duration = Duration::from_millis(20);

type IsAllowed = Result<bool, String>;

#[derive(Clone)]
pub struct RemoteAccess(Arc<Policies>);

struct Policies {
    files: Vec<PathBuf>,
    windows: Option<WindowsPolicy>,
    look_every: Duration,
}

struct WindowsPolicy {
    read: Box<dyn Fn() -> IsAllowed + Send + Sync>,
    kept_for: fn(&IsAllowed) -> Duration,
    last: Mutex<Option<(Instant, IsAllowed)>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PolicyFile {
    #[serde(default = "allowed")]
    remote_access: bool,
}

const fn allowed() -> bool {
    true
}

impl RemoteAccess {
    #[must_use]
    pub fn of_this_computer(inside_wsl: bool) -> Self {
        let own = POLICY_FILE.map(PathBuf::from);
        let more = std::env::var_os(MORE_POLICY_VAR).map(PathBuf::from);
        Self(Arc::new(Policies {
            files: own.into_iter().chain(more).collect(),
            windows: windows_policy(inside_wsl),
            look_every: LOOK_EVERY,
        }))
    }

    #[must_use]
    pub fn only_from(path: PathBuf) -> Self {
        Self(Arc::new(Policies {
            files: vec![path],
            windows: None,
            look_every: QUICK_LOOK_EVERY,
        }))
    }

    pub async fn require(&self) -> Result<(), CommandError> {
        let policies = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || policies.look())
            .await
            .unwrap_or_else(|error| Err(not_known("its policy", &error.to_string())))
            .map_err(|message| CommandError { message })
    }

    pub(crate) async fn until_turned_off(&self) -> CommandError {
        loop {
            if let Err(error) = self.require().await {
                return error;
            }
            tokio::time::sleep(self.0.look_every).await;
        }
    }

    pub(crate) async fn until_allowed(&self) {
        while self.require().await.is_err() {
            tokio::time::sleep(self.0.look_every).await;
        }
    }
}

impl Policies {
    fn look(&self) -> Result<(), String> {
        for path in &self.files {
            judge(&path.display().to_string(), read_file(path))?;
        }
        match &self.windows {
            Some(windows) => judge(
                &format!("the Windows policy {WINDOWS_PLACE}"),
                windows.look(),
            ),
            None => Ok(()),
        }
    }
}

fn judge(place: &str, is_allowed: IsAllowed) -> Result<(), String> {
    match is_allowed {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "remote access is turned off on this computer by {place}; only an administrator can change that"
        )),
        Err(why) => Err(not_known(place, &why)),
    }
}

fn not_known(place: &str, why: &str) -> String {
    format!(
        "remote access counts as turned off on this computer, because crewdeck could not read {place}: {why}"
    )
}

fn read_file(path: &Path) -> IsAllowed {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound && !is_there(path) => return Ok(true),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_slice::<PolicyFile>(&bytes)
        .map(|policy| policy.remote_access)
        .map_err(|error| error.to_string())
}

fn is_there(path: &Path) -> bool {
    !fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

impl WindowsPolicy {
    fn asked_from_wsl(locate: Arc<LocateWindowsProgram>, limit: Duration) -> Self {
        Self {
            read: Box::new(move || ask_from_wsl(&locate, limit)),
            kept_for: |answer| match answer {
                Ok(_) => WINDOWS_ANSWER_KEPT,
                Err(_) => WINDOWS_SILENCE_KEPT,
            },
            last: Mutex::default(),
        }
    }

    fn look(&self) -> IsAllowed {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, answer)) = &*last
            && at.elapsed() < (self.kept_for)(answer)
        {
            return answer.clone();
        }
        let answer = (self.read)();
        *last = Some((Instant::now(), answer.clone()));
        answer
    }
}

fn ask_from_wsl(locate: &Arc<LocateWindowsProgram>, limit: Duration) -> IsAllowed {
    let ask = || ask_windows(locate, Vec::new(), limit).map_err(|error| error.to_string());
    let mut answer = ask()?;
    for wait in WAITS_BEFORE_ASKING_AGAIN {
        if answer.status.success() || answer.status.code() == Some(EXIT_NOT_READABLE) {
            break;
        }
        std::thread::sleep(wait);
        answer = ask()?;
    }
    if !answer.status.success() {
        return Err(format!(
            "Windows PowerShell could not read it ({})",
            answer.status
        ));
    }
    match String::from_utf8_lossy(&answer.output).trim() {
        "missing" => Ok(true),
        value => meaning(value.parse().ok()),
    }
}

fn meaning(value: Option<u32>) -> IsAllowed {
    match value {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err("RemoteAccess must be a DWORD with the value 0 or 1".to_owned()),
    }
}

fn windows_policy(inside_wsl: bool) -> Option<WindowsPolicy> {
    if inside_wsl {
        let locate = || find_powershell(WINDOWS_SCRIPT);
        Some(WindowsPolicy::asked_from_wsl(
            Arc::new(locate),
            WINDOWS_LIMIT,
        ))
    } else {
        registry_policy()
    }
}

#[cfg(not(windows))]
const fn registry_policy() -> Option<WindowsPolicy> {
    None
}

#[cfg(windows)]
fn registry_policy() -> Option<WindowsPolicy> {
    Some(WindowsPolicy {
        read: Box::new(|| registry::read(windows_registry::LOCAL_MACHINE, registry::POLICY)),
        kept_for: |_| Duration::ZERO,
        last: Mutex::default(),
    })
}

#[cfg(windows)]
mod registry {
    use windows_registry::{Key, Type};

    use super::{IsAllowed, meaning};

    pub(super) const POLICY: &str = r"SOFTWARE\Policies\crewdeck";
    const NAME: &str = "RemoteAccess";
    const NOT_FOUND: u32 = 0x8007_0002;

    pub(super) fn read(root: &Key, path: &str) -> IsAllowed {
        let value = root.open(path).and_then(|key| key.get_value(NAME));
        match value {
            Ok(value) if value.ty() == Type::U32 => meaning(u32::try_from(value).ok()),
            Ok(_) => meaning(None),
            Err(error) if error.code().0.cast_unsigned() == NOT_FOUND => Ok(true),
            Err(error) => Err(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteAccess, read_file};

    #[test]
    fn only_a_file_that_says_so_clearly_keeps_remote_access_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        assert_eq!(read_file(&path), Ok(true));
        for (text, expected) in [
            (r#"{ "remoteAccess": false }"#, Some(false)),
            (r#"{ "remoteAccess": true }"#, Some(true)),
            ("{}", Some(true)),
            ("", None),
            ("remoteAccess: false", None),
            (r#"{ "remoteAccess": "false" }"#, None),
            (r#"{ "remoteAccess": null }"#, None),
            (r#"{ "remoteaccess": false }"#, None),
            (r#"{ "remoteAccess": true, "remoteAccess": false }"#, None),
        ] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(read_file(&path).ok(), expected, "{text}");
        }
    }

    #[tokio::test]
    async fn a_policy_that_cannot_be_read_counts_as_off_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        std::fs::create_dir(&path).unwrap();
        let access = RemoteAccess::only_from(path.clone());
        let message = access.require().await.unwrap_err().message;
        let start = format!(
            "remote access counts as turned off on this computer, because crewdeck could not read {}: ",
            path.display()
        );
        assert!(
            message.len() > start.len() && message.starts_with(&start),
            "{message}"
        );
        std::fs::remove_dir(&path).unwrap();
        access.require().await.unwrap();
    }

    #[cfg(unix)]
    mod on_unix {
        use std::os::unix::fs::{PermissionsExt, symlink};
        use std::path::{Path, PathBuf};
        use std::sync::Arc;
        use std::time::Duration;

        use super::super::{RemoteAccess, WindowsPolicy, read_file};
        use crate::wsl::{WindowsError, WindowsProgram};

        fn windows(folder: &Path, script: &str) -> WindowsPolicy {
            let path = folder.join("powershell");
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
            let locate = move || {
                Ok(WindowsProgram {
                    path: path.clone(),
                    args: Vec::new(),
                })
            };
            WindowsPolicy::asked_from_wsl(Arc::new(locate), Duration::from_secs(20))
        }

        #[test]
        fn a_link_that_leads_nowhere_is_not_a_missing_file() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("policy.json");
            symlink(dir.path().join("gone"), &path).unwrap();
            assert!(read_file(&path).is_err());
        }

        #[test]
        fn inside_wsl_the_answer_of_windows_decides_too() {
            let dir = tempfile::tempdir().unwrap();
            for (script, expected) in [
                ("echo missing", Some(true)),
                ("printf '1\\r\\n'", Some(true)),
                ("printf '0\\r\\n'", Some(false)),
                ("echo 2", None),
                ("echo other", None),
                ("true", None),
                ("echo 1; exit 42", None),
            ] {
                assert_eq!(
                    windows(dir.path(), script).look().ok(),
                    expected,
                    "{script}"
                );
            }
        }

        #[test]
        fn a_windows_that_cannot_be_asked_counts_as_off() {
            let locate = || Err(WindowsError::InteropOff);
            let policy = WindowsPolicy::asked_from_wsl(Arc::new(locate), Duration::from_secs(1));
            assert_eq!(
                policy.look(),
                Err("WSL is set not to start Windows programs".to_owned())
            );
        }

        #[test]
        fn windows_is_not_asked_again_right_away() {
            let dir = tempfile::tempdir().unwrap();
            let asked = dir.path().join("asked");
            let script = format!("echo once >> '{}'; echo missing", asked.display());
            let policy = windows(dir.path(), &script);
            assert_eq!((policy.look(), policy.look()), (Ok(true), Ok(true)));
            assert_eq!(std::fs::read_to_string(asked).unwrap(), "once\n");
        }

        #[test]
        fn a_windows_program_that_did_not_get_going_is_started_again() {
            let dir = tempfile::tempdir().unwrap();
            let asked = dir.path().join("asked");
            let after = |exit: i32| {
                let _ = std::fs::remove_file(&asked);
                let asked = asked.display();
                let script = format!(
                    "[ -e '{asked}' ] && echo 0 && exit; echo once > '{asked}'; exit {exit}"
                );
                windows(dir.path(), &script).look().ok()
            };
            assert_eq!(after(1), Some(false));
            assert_eq!(after(42), None);
        }

        #[tokio::test]
        async fn a_file_that_allows_it_does_not_overrule_windows() {
            let dir = tempfile::tempdir().unwrap();
            let file: PathBuf = dir.path().join("policy.json");
            std::fs::write(&file, r#"{ "remoteAccess": true }"#).unwrap();
            let access = RemoteAccess(Arc::new(super::super::Policies {
                files: vec![file],
                windows: Some(windows(dir.path(), "echo 0")),
                look_every: Duration::from_millis(20),
            }));
            assert_eq!(
                access.require().await.unwrap_err().message,
                r"remote access is turned off on this computer by the Windows policy HKEY_LOCAL_MACHINE\SOFTWARE\Policies\crewdeck; only an administrator can change that"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_answers_the_same_from_the_registry_and_to_its_powershell() {
        use std::process::Command;

        use windows_registry::CURRENT_USER;

        use super::{WINDOWS_SCRIPT, registry};

        let path = format!(r"Software\crewdeck-test-{}", std::process::id());
        let script = WINDOWS_SCRIPT.replace(
            r"HKLM:\SOFTWARE\Policies\crewdeck",
            &format!(r"HKCU:\{path}"),
        );
        assert!(script.contains(&path));
        let to_powershell = || {
            let output = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        assert_eq!(registry::read(CURRENT_USER, &path), Ok(true));
        assert_eq!(to_powershell(), "missing");
        let key = CURRENT_USER.create(&path).unwrap();
        assert_eq!(registry::read(CURRENT_USER, &path), Ok(true));
        assert_eq!(to_powershell(), "missing");
        for (value, expected) in [(0, Some(false)), (1, Some(true)), (2, None)] {
            key.set_u32("RemoteAccess", value).unwrap();
            assert_eq!(registry::read(CURRENT_USER, &path).ok(), expected);
            assert_eq!(to_powershell(), value.to_string());
        }
        key.set_string("RemoteAccess", "0").unwrap();
        assert!(registry::read(CURRENT_USER, &path).is_err());
        assert_eq!(to_powershell(), "other");
        drop(key);
        CURRENT_USER.remove_tree(&path).unwrap();
    }
}

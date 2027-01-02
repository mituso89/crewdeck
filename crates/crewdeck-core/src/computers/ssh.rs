use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crewdeck_acp::{LaunchResolution, resolve_command};
use crewdeck_process::{ProcessTree, read_kept};
use crewdeck_types::ComputerId;
use tokio::process::Command;

use super::problem::{LinkProblem, ProblemKind};
use crate::RemoteAccess;

const CONFIG_FILE: &str = "ssh-config";
const ADDRESS_MAX_CHARS: usize = 255;
const RESOLVED_MAX_BYTES: usize = 64 * 1024;
const NOT_FOUND_THERE: &str = "crewdeck-cli-not-found";

const OWN_SSH_SETTINGS: [(&str, &str); 19] = [
    ("BatchMode", "yes"),
    ("StrictHostKeyChecking", "yes"),
    ("VerifyHostKeyDNS", "no"),
    ("NoHostAuthenticationForLocalhost", "no"),
    ("UpdateHostKeys", "no"),
    ("ForwardAgent", "no"),
    ("ForwardX11", "no"),
    ("ClearAllForwardings", "yes"),
    ("Tunnel", "no"),
    ("ControlMaster", "no"),
    ("ControlPath", "none"),
    ("PermitLocalCommand", "no"),
    ("RemoteCommand", "none"),
    ("RequestTTY", "no"),
    ("LogLevel", "ERROR"),
    ("ConnectTimeout", "15"),
    ("ServerAliveInterval", "5"),
    ("ServerAliveCountMax", "3"),
    ("Compression", "yes"),
];

const START_THERE: &str = concat!(
    r#"for cli in crewdeck-cli "#,
    r#"/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli "#,
    r#""$HOME/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli" "#,
    r#"/usr/local/bin/crewdeck-cli; "#,
    r#"do command -v "$cli" >/dev/null 2>&1 && exec "$cli" connect; done; "#,
    r#"echo crewdeck-cli-not-found; exit 127"#,
);

pub fn computer_address(text: &str) -> Result<String, String> {
    let address = text.trim();
    if address.is_empty() {
        return Err("write the SSH address of the computer first".to_owned());
    }
    let is_plain = |c: char| {
        c.is_ascii_alphanumeric()
            || matches!(c, '.' | '_' | '-' | '@' | ':' | '/' | '[' | ']' | '%' | '+')
    };
    if address.starts_with('-')
        || address.len() > ADDRESS_MAX_CHARS
        || !address.chars().all(is_plain)
    {
        return Err(
            "write only the address, such as mac-mini or me@192.168.1.20, without spaces or options"
                .to_owned(),
        );
    }
    Ok(address.to_owned())
}

pub(super) fn terminal_command(address: &str) -> String {
    format!("ssh {}", shell_words::quote(address))
}

pub(super) fn says_not_found(line: &str) -> bool {
    line.trim_end().ends_with(NOT_FOUND_THERE)
}

#[derive(Clone)]
pub struct SshSetup {
    pub program: PathBuf,
    pub user_config: Option<PathBuf>,
    pub system_config: Option<PathBuf>,
    pub folder: PathBuf,
    pub remote_access: RemoteAccess,
}

impl SshSetup {
    #[must_use]
    pub fn of_this_computer(data_dir: &Path, remote_access: RemoteAccess) -> Self {
        Self {
            program: PathBuf::from("ssh"),
            user_config: dirs::home_dir().map(|home| home.join(".ssh").join("config")),
            system_config: system_config(),
            folder: data_dir.join("computers"),
            remote_access,
        }
    }

    pub(super) async fn ready(&self, address: &str) -> Result<Ssh, LinkProblem> {
        let allowed = self.remote_access.require().await;
        allowed.map_err(|why| LinkProblem::off_by_policy(address, &why))?;
        let Ok(launch) = resolve_command(&self.program).await else {
            return Err(LinkProblem::new(
                ProblemKind::NoSsh,
                "The ssh program was not found on this computer. Install OpenSSH, then try again.",
            ));
        };
        self.write_config().map_err(|error| not_started(&error))?;
        Ok(Ssh {
            launch,
            folder: self.folder.clone(),
        })
    }

    fn write_config(&self) -> io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let path = self.folder.join(CONFIG_FILE);
        let text = self.config_text();
        if fs::read_to_string(&path).is_ok_and(|current| current == text) {
            return Ok(());
        }
        let new = self
            .folder
            .join(format!("{CONFIG_FILE}-{}", ComputerId::new()));
        fs::write(&new, text)?;
        fs::rename(new, path)
    }

    fn config_text(&self) -> String {
        let own = OWN_SSH_SETTINGS
            .iter()
            .map(|(name, value)| format!("{name} {value}\n"));
        let included = [&self.user_config, &self.system_config]
            .into_iter()
            .flatten()
            .map(|path| {
                let path = path.to_string_lossy().replace('\\', "/");
                format!("Include \"{path}\"\n")
            });
        own.chain(included).collect()
    }
}

pub(super) struct Ssh {
    launch: LaunchResolution,
    folder: PathBuf,
}

impl Ssh {
    pub fn start(&self, address: &str) -> Result<ProcessTree, LinkProblem> {
        let mut command = self.command();
        command
            .args(["--", address])
            .arg(format!("sh -c {}", shell_words::quote(START_THERE)))
            .stdin(Stdio::piped())
            .stderr(Stdio::piped());
        ProcessTree::spawn_without_terminal(command).map_err(|error| not_started(&error))
    }

    pub async fn resolved(&self, address: &str) -> Option<String> {
        let mut command = self.command();
        command
            .args(["-G", "--", address])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        let mut tree = ProcessTree::spawn_without_terminal(command).ok()?;
        let settings = read_kept(tree.stdout()?, RESOLVED_MAX_BYTES).await;
        let status = tree.exited().await.ok()?;
        status.success().then(|| settings.text())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.launch.program);
        command
            .args(["-F", CONFIG_FILE])
            .current_dir(&self.folder)
            .env("PATH", &self.launch.path_env)
            .env("SSH_ASKPASS_REQUIRE", "never")
            .env_remove("SSH_ASKPASS")
            .stdout(Stdio::piped());
        command
    }
}

fn not_started(error: &io::Error) -> LinkProblem {
    LinkProblem::new(
        ProblemKind::NoSsh,
        format!("ssh could not be started on this computer: {error}"),
    )
}

#[cfg(unix)]
fn system_config() -> Option<PathBuf> {
    Some(PathBuf::from("/etc/ssh/ssh_config"))
}

#[cfg(not(unix))]
fn system_config() -> Option<PathBuf> {
    std::env::var_os("ProgramData")
        .map(|folder| PathBuf::from(folder).join("ssh").join("ssh_config"))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::SshSetup;
    use super::{computer_address, terminal_command};

    #[test]
    fn an_address_is_one_plain_word() {
        for address in [
            "mac-mini",
            "me@192.168.1.20",
            "ssh://me@box:2222",
            "me@fe80::1%eth0",
        ] {
            assert_eq!(
                computer_address(&format!(" {address} ")),
                Ok(address.to_owned())
            );
        }
        for wrong in [
            "",
            "  ",
            "ssh mac-mini",
            "-oProxyCommand=x",
            "a;b",
            "$(x)",
            "a'b",
            "b\u{fc}ro",
        ] {
            assert!(computer_address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_command_to_run_is_safe_to_paste() {
        assert_eq!(terminal_command("mac-mini"), "ssh mac-mini");
        assert_eq!(terminal_command("me@[::1]"), "ssh 'me@[::1]'");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ssh_takes_the_own_settings_first_then_those_of_the_user_then_of_the_system() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("some one");
        std::fs::create_dir_all(&folder).unwrap();
        let (user, system) = (folder.join("config"), folder.join("system"));
        std::fs::write(
            &user,
            "Host box\n  HostName 192.0.2.1\n  User me\n  BatchMode no\n  StrictHostKeyChecking no\n  VerifyHostKeyDNS yes\n  NoHostAuthenticationForLocalhost yes\n  ForwardAgent yes\n  ForwardX11 yes\n  LocalForward 8080 localhost:80\n  ControlMaster auto\n  ControlPath /tmp/shared\n",
        )
        .unwrap();
        std::fs::write(&system, "User other\nPort 2222\n").unwrap();
        let setup = SshSetup {
            program: "ssh".into(),
            user_config: Some(user),
            system_config: Some(system),
            folder: dir.path().join("computers"),
            remote_access: crate::RemoteAccess::only_from(dir.path().join("policy.json")),
        };
        let settings = setup
            .ready("box")
            .await
            .unwrap()
            .resolved("box")
            .await
            .unwrap();
        let value = |name: &str| {
            let found = settings
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(setting, _)| *setting == name);
            found.map(|(_, value)| match value {
                "true" => "yes",
                "false" => "no",
                other => other,
            })
        };
        for (name, expected) in [
            ("batchmode", Some("yes")),
            ("stricthostkeychecking", Some("yes")),
            ("verifyhostkeydns", Some("no")),
            ("nohostauthenticationforlocalhost", Some("no")),
            ("forwardagent", Some("no")),
            ("forwardx11", Some("no")),
            ("clearallforwardings", Some("yes")),
            ("localforward", None),
            ("controlmaster", Some("no")),
            ("controlpath", None),
            ("hostname", Some("192.0.2.1")),
            ("user", Some("me")),
            ("port", Some("2222")),
        ] {
            assert_eq!(value(name), expected, "{name}");
        }
    }
}

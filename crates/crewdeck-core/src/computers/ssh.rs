use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crewdeck_acp::{LaunchResolution, resolve_command};
use crewdeck_process::{ProcessTree, read_kept};
use crewdeck_types::ComputerId;
use tokio::process::Command;

use super::problem::{LinkProblem, ProblemKind};

const CONFIG_FILE: &str = "ssh-config";
const ADDRESS_MAX_CHARS: usize = 255;
const RESOLVED_MAX_BYTES: usize = 64 * 1024;
const NOT_FOUND_THERE: &str = "crewdeck-cli-not-found";

const OWN_SSH_SETTINGS: [(&str, &str); 16] = [
    ("BatchMode", "yes"),
    ("StrictHostKeyChecking", "yes"),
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
];

const START_THERE: &str = concat!(
    r#"for cli in crewdeck-cli "$HOME/.local/bin/crewdeck-cli" "#,
    r#"/usr/local/bin/crewdeck-cli /opt/homebrew/bin/crewdeck-cli "#,
    r#"/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli "#,
    r#""$HOME/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli"; "#,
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
    line.trim() == NOT_FOUND_THERE
}

#[derive(Debug, Clone)]
pub struct SshSetup {
    pub program: PathBuf,
    pub user_config: Option<PathBuf>,
    pub system_config: Option<PathBuf>,
    pub folder: PathBuf,
}

impl SshSetup {
    #[must_use]
    pub fn of_this_computer(data_dir: &Path) -> Self {
        Self {
            program: PathBuf::from("ssh"),
            user_config: dirs::home_dir().map(|home| home.join(".ssh").join("config")),
            system_config: system_config(),
            folder: data_dir.join("computers"),
        }
    }

    pub(super) async fn ready(&self) -> Result<Ssh, LinkProblem> {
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
    use super::{SshSetup, computer_address, terminal_command};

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

    #[test]
    fn the_own_settings_come_before_the_configs_of_the_user_and_the_system() {
        let setup = SshSetup {
            program: "ssh".into(),
            user_config: Some("/home/some one/.ssh/config".into()),
            system_config: Some("/etc/ssh/ssh_config".into()),
            folder: "/unused".into(),
        };
        let text = setup.config_text();
        let user = text
            .find("Include \"/home/some one/.ssh/config\"\n")
            .unwrap();
        let system = text.find("Include \"/etc/ssh/ssh_config\"\n").unwrap();
        for own in [
            "BatchMode yes",
            "StrictHostKeyChecking yes",
            "ForwardAgent no",
        ] {
            assert!(text.find(own).unwrap() < user, "{own}");
        }
        assert!(user < system);
    }
}

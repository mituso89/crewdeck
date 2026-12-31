use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crewdeck_core::inside_wsl;

use super::{
    SHOWN_LOG_LINES, ServiceManager, Started, State, remove_definition, run_program, try_program,
};

const UNIT: &str = "crewdeck.service";
const GUIDE: &str = "https://github.com/mituso89/crewdeck/blob/main/docs/no-screen.md";

pub(super) struct Systemd {
    file: PathBuf,
}

impl Systemd {
    pub(super) fn find() -> Result<Self, String> {
        let config = dirs::config_dir()
            .ok_or_else(|| "no configuration folder is available for your user".to_owned())?;
        Ok(Self {
            file: config.join("systemd").join("user").join(UNIT),
        })
    }

    async fn property(&self, name: &str) -> Result<String, String> {
        let property = format!("--property={name}");
        run_program("systemctl", &["--user", "show", UNIT, &property, "--value"])
            .await
            .map(|value| value.trim().to_owned())
            .map_err(|error| format!("systemd does not run services for your user here: {error}"))
    }
}

impl ServiceManager for Systemd {
    fn file(&self) -> &Path {
        &self.file
    }

    fn definition(&self, program: &str, data_dir: &str) -> String {
        format!(
            "[Unit]
Description=crewdeck without a window
Documentation={GUIDE}
StartLimitIntervalSec=0

[Service]
Type=exec
ExecStart=:{} {}
Restart=on-failure
RestartSec=30
KillMode=mixed
OOMPolicy=continue

[Install]
WantedBy=default.target
",
            quoted(program),
            self.data_dir_arguments(data_dir)
        )
    }

    fn data_dir_arguments(&self, data_dir: &str) -> String {
        format!("--data-dir {} run", quoted(data_dir))
    }

    fn log_command(&self) -> String {
        format!("journalctl --user -u {UNIT}")
    }

    fn log_end(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|now| u64::try_from(now.as_micros()).ok())
            .unwrap_or_default()
    }

    async fn log_after(&self, end: u64) -> Result<String, String> {
        let since = format!("--since=@{}.{:06}", end / 1_000_000, end % 1_000_000);
        let lines = format!("--lines={SHOWN_LOG_LINES}");
        let unit = format!("_SYSTEMD_USER_UNIT={UNIT}");
        let args = ["--user", "--quiet", "--output=cat", &since, &lines, &unit];
        run_program("journalctl", &args).await
    }

    async fn state(&self) -> Result<State, String> {
        let on = self.property("UnitFileState").await? == "enabled";
        let active = self.property("ActiveState").await?;
        Ok(State {
            on,
            running: active == "active",
            running_or_waiting: !matches!(active.as_str(), "inactive" | "failed"),
        })
    }

    async fn has_ended(&self) -> Result<bool, String> {
        Ok(self.property("ActiveState").await? != "active")
    }

    async fn start(&self) -> Result<Started, String> {
        for args in [
            &["--user", "daemon-reload"][..],
            &["--user", "enable", UNIT],
            &["--user", "start", UNIT],
        ] {
            run_program("systemctl", args).await?;
        }
        Ok(Started::Now)
    }

    async fn stop(&self) -> Result<(), String> {
        if self.property("ActiveState").await? == "inactive" {
            return Ok(());
        }
        run_program("systemctl", &["--user", "stop", UNIT])
            .await
            .map(|_| ())
    }

    async fn forget(&self) -> Result<(), String> {
        if self.file.exists() {
            run_program("systemctl", &["--user", "disable", UNIT]).await?;
        }
        remove_definition(&self.file)?;
        run_program("systemctl", &["--user", "daemon-reload"])
            .await
            .map(|_| ())
    }

    async fn notes(&self) -> Result<Vec<String>, String> {
        let user = run_program("id", &["-un"]).await?.trim().to_owned();
        let args = ["show-user", &user, "--property=Linger", "--value"];
        let starts_alone = try_program("loginctl", &args)
            .await
            .is_ok_and(|output| output.stdout.trim_ascii() == b"yes");
        let mut notes = if starts_alone {
            vec!["it starts without a login".to_owned()]
        } else {
            vec![
                "without a login it does not start, and it stops when you sign out, until an administrator runs this line once:".to_owned(),
                format!("  sudo loginctl enable-linger {user}"),
            ]
        };
        if inside_wsl() {
            notes.push(format!(
                "Windows stops WSL when nothing uses it, also with this service; see {GUIDE}#wsl"
            ));
        }
        Ok(notes)
    }
}

fn quoted(text: &str) -> String {
    let escaped = text
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_characters_of_a_path_stay_text_in_the_unit() {
        let unit = Systemd {
            file: PathBuf::new(),
        }
        .definition("/opt/crew deck/crewdeck-cli", r#"/data/50% "$HOME" a\b"#);

        assert!(
            unit.contains(
                r#"ExecStart=:"/opt/crew deck/crewdeck-cli" --data-dir "/data/50%% \"$HOME\" a\\b" run"#
            ),
            "{unit}"
        );
    }
}

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{ServiceManager, Started, State, remove_definition, run_program, try_program};

const LABEL: &str = "io.github.mituso89.crewdeck.cli";
const LOG_FILE: &str = "crewdeck-cli.log";
const STOP_SECONDS: u64 = 60;
const STOP_WAIT: Duration = Duration::from_secs(STOP_SECONDS + 15);
const STOP_POLL: Duration = Duration::from_millis(200);

pub(super) struct Launchd {
    file: PathBuf,
    log: PathBuf,
    desktop: String,
}

impl Launchd {
    pub(super) async fn find() -> Result<Self, String> {
        let library = dirs::home_dir()
            .ok_or_else(|| "no home folder is available for your user".to_owned())?
            .join("Library");
        let user = run_program("id", &["-u"]).await?;
        Ok(Self {
            file: library.join("LaunchAgents").join(format!("{LABEL}.plist")),
            log: library.join("Logs").join(LOG_FILE),
            desktop: format!("gui/{}", user.trim()),
        })
    }

    fn target(&self) -> String {
        format!("{}/{LABEL}", self.desktop)
    }

    async fn described(&self, target: &str) -> Result<Option<String>, String> {
        let output = try_program("launchctl", &["print", target]).await?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
    }
}

impl ServiceManager for Launchd {
    fn file(&self) -> &Path {
        &self.file
    }

    fn definition(&self, program: &str, data_dir: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
		{data_dir_arguments}
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>30</integer>
	<key>ExitTimeOut</key>
	<integer>{STOP_SECONDS}</integer>
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#,
            program = escaped(program),
            data_dir_arguments = self.data_dir_arguments(data_dir),
            log = escaped(&self.log.to_string_lossy()),
        )
    }

    fn data_dir_arguments(&self, data_dir: &str) -> String {
        format!(
            "<string>--data-dir</string>
		<string>{}</string>
		<string>run</string>",
            escaped(data_dir)
        )
    }

    fn log_command(&self) -> String {
        format!("tail \"{}\"", self.log.display())
    }

    fn log_end(&self) -> u64 {
        fs::metadata(&self.log).map_or(0, |log| log.len())
    }

    async fn log_after(&self, end: u64) -> Result<String, String> {
        let mut added = Vec::new();
        File::open(&self.log)
            .and_then(|mut log| {
                log.seek(SeekFrom::Start(end))?;
                log.read_to_end(&mut added)
            })
            .map_err(|error| format!("{} could not be read: {error}", self.log.display()))?;
        Ok(String::from_utf8_lossy(&added).into_owned())
    }

    async fn state(&self) -> Result<State, String> {
        let described = self.described(&self.target()).await?;
        Ok(State {
            on: self.file.exists(),
            running: described.as_deref().is_some_and(is_running),
            running_or_waiting: described.is_some(),
        })
    }

    async fn has_ended(&self) -> Result<bool, String> {
        let described = self.described(&self.target()).await?;
        Ok(described.is_some_and(|text| has_exited(&text)))
    }

    async fn start(&self) -> Result<Started, String> {
        if self.described(&self.desktop).await?.is_none() {
            return Ok(Started::AtSignIn);
        }
        let file = self.file.to_string_lossy();
        run_program("launchctl", &["enable", &self.target()]).await?;
        run_program("launchctl", &["bootstrap", &self.desktop, &file]).await?;
        Ok(Started::Now)
    }

    async fn stop(&self) -> Result<(), String> {
        let target = self.target();
        if self.described(&target).await?.is_none() {
            return Ok(());
        }
        let asked = run_program("launchctl", &["bootout", &target]).await;
        let deadline = Instant::now() + STOP_WAIT;
        while self.described(&target).await?.is_some() {
            if Instant::now() >= deadline {
                asked?;
                return Err(format!(
                    "crewdeck did not stop within {} seconds",
                    STOP_WAIT.as_secs()
                ));
            }
            tokio::time::sleep(STOP_POLL).await;
        }
        Ok(())
    }

    async fn forget(&self) -> Result<(), String> {
        remove_definition(&self.file)
    }

    async fn notes(&self) -> Result<Vec<String>, String> {
        Ok(vec![
            "after a restart it starts when you sign in on the desktop of this Mac".to_owned(),
        ])
    }
}

fn value<'a>(described: &'a str, name: &str) -> Option<&'a str> {
    described
        .lines()
        .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(" = "))
}

fn is_running(described: &str) -> bool {
    value(described, "state") == Some("running")
}

fn has_exited(described: &str) -> bool {
    !is_running(described)
        && value(described, "last exit code").is_some_and(|code| code != "(never exited)")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_characters_of_a_path_stay_text_in_the_start_item() {
        let item = Launchd {
            file: PathBuf::new(),
            log: PathBuf::from("/Users/a/Library/Logs/crewdeck-cli.log"),
            desktop: "gui/501".to_owned(),
        }
        .definition("/Applications/crewdeck.app/crewdeck-cli", "/data/a & <b>");

        assert!(
            item.contains("<string>/data/a &amp; &lt;b&gt;</string>"),
            "{item}"
        );
    }

    #[test]
    fn only_the_state_of_the_start_item_itself_counts() {
        let running = "gui/501/x = {\n\tactive count = 1\n\tstate = running\n\n\tendpoints = {\n\t\tstate = active\n";
        let waiting =
            "gui/501/x = {\n\tstate = spawn scheduled\n\tother = {\n\t\tstate = running\n";
        assert!(is_running(running));
        assert!(!is_running(waiting));
    }

    #[test]
    fn a_start_item_has_ended_only_after_its_program_exited() {
        let described = |state, code| {
            format!("gui/501/x = {{\n\tstate = {state}\n\tlast exit code = {code}\n}}\n")
        };
        assert!(has_exited(&described("spawn scheduled", "1")));
        assert!(!has_exited(&described("spawn scheduled", "(never exited)")));
        assert!(!has_exited(&described("running", "1")));
    }

    #[tokio::test]
    async fn only_what_was_added_to_the_log_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(LOG_FILE);
        let item = Launchd {
            file: PathBuf::new(),
            log: log.clone(),
            desktop: "gui/501".to_owned(),
        };
        assert_eq!(item.log_end(), 0);
        fs::write(&log, "from before\n").unwrap();
        let end = item.log_end();
        fs::write(&log, "from before\nfrom this start\n").unwrap();

        assert_eq!(item.log_after(end).await.unwrap(), "from this start\n");
    }
}

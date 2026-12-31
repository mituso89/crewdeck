#![expect(
    dead_code,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors, and this program uses only some of them"
)]

mod support;

#[cfg(target_os = "linux")]
mod with_scripted_systemd {
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use std::time::{Duration, Instant};

    use crewdeck_core::DataDirLock;

    use crate::support::{DEADLINE, cli_command, run_command};

    struct Computer {
        dir: tempfile::TempDir,
    }

    impl Computer {
        fn new(systemctl: &str, lingers: &str) -> Self {
            let computer = Self {
                dir: tempfile::tempdir().expect("computer folder"),
            };
            std::fs::create_dir(computer.path("bin")).expect("program folder");
            computer.add_program("systemctl", systemctl);
            computer.add_program("loginctl", &format!("echo {lingers}"));
            computer.add_program("sudo", "");
            computer
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn add_program(&self, name: &str, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let program = self.path("bin").join(name);
            let calls = self.path("calls");
            let text = format!("#!/bin/sh\necho {name} $* >> {}\n{body}\n", calls.display());
            std::fs::write(&program, text).expect("scripted program");
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("make the program executable");
        }

        fn unit(&self) -> PathBuf {
            self.path("config/systemd/user/crewdeck.service")
        }

        fn install_earlier_service(&self, data: &Path) -> String {
            std::fs::create_dir_all(data).expect("data folder");
            let data = data.canonicalize().expect("full data folder path");
            let unit = format!(
                "[Service]\nExecStart=:\"/earlier/crewdeck-cli\" --data-dir \"{}\" run\n",
                data.display()
            );
            let file = self.unit();
            std::fs::create_dir_all(file.parent().expect("unit folder")).expect("unit folder");
            std::fs::write(file, &unit).expect("earlier unit");
            unit
        }

        fn service(&self, action: &str) -> Output {
            let path = std::env::var("PATH").expect("PATH");
            let mut command = cli_command(&self.path("data"));
            command
                .args(["service", action])
                .env("XDG_CONFIG_HOME", self.path("config"))
                .env("PATH", format!("{}:{path}", self.path("bin").display()));
            run_command(command, DEADLINE, "crewdeck-cli service")
        }

        fn calls(&self) -> String {
            std::fs::read_to_string(self.path("calls")).unwrap_or_default()
        }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    const NOT_INSTALLED: &str = r#"case "$*" in *ActiveState*) echo inactive;; esac"#;
    const INSTALLED: &str =
        r#"case "$*" in *ActiveState*) echo active;; *UnitFileState*) echo enabled;; esac"#;

    #[test]
    fn a_data_folder_in_use_is_refused_before_anything_is_installed() {
        let computer = Computer::new(NOT_INSTALLED, "no");
        let data = computer.path("data");
        std::fs::create_dir(&data).unwrap();
        let _open_app = DataDirLock::acquire(&data).unwrap();

        let output = computer.service("on");

        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("crewdeck is already running on this data folder"),
            "{stderr}"
        );
        assert!(!computer.unit().exists());
        assert!(!computer.calls().contains("enable"), "{}", computer.calls());
    }

    #[test]
    fn a_refused_on_leaves_the_earlier_service_alone() {
        for (state, folder) in [
            ("active", "other data"),
            ("activating", "other data"),
            ("activating", "data"),
        ] {
            let computer = Computer::new(
                &INSTALLED.replace("echo active", &format!("echo {state}")),
                "no",
            );
            let earlier = computer.install_earlier_service(&computer.path(folder));
            let data = computer.path("data");
            std::fs::create_dir_all(&data).unwrap();
            let _open_app = DataDirLock::acquire(&data).unwrap();

            let output = computer.service("on");

            let stderr = text(&output.stderr);
            let calls = computer.calls();
            assert_eq!(output.status.code(), Some(1), "{state} {folder}: {stderr}");
            assert!(
                stderr.contains("crewdeck is already running on this data folder"),
                "{state} {folder}: {stderr}"
            );
            assert!(!calls.contains("--user stop"), "{state} {folder}: {calls}");
            assert!(!calls.contains("--user start"), "{state} {folder}: {calls}");
            assert_eq!(std::fs::read_to_string(computer.unit()).unwrap(), earlier);
        }
    }

    const STARTS_ONLY_THE_EARLIER: &str = r#"case "$*" in
*ActiveState*) echo active;;
*UnitFileState*) echo enabled;;
"--user start"*)
  grep -q /earlier/ "$XDG_CONFIG_HOME/systemd/user/crewdeck.service" || { echo 'no such program' >&2; exit 1; }
  echo earlier service started >> "$XDG_CONFIG_HOME/../calls";;
esac"#;

    #[test]
    fn a_failing_start_brings_the_earlier_service_back() {
        for folder in ["other data", "data"] {
            let computer = Computer::new(STARTS_ONLY_THE_EARLIER, "no");
            let running_on = computer.path(folder);
            let earlier = computer.install_earlier_service(&running_on);
            let running = DataDirLock::acquire(&running_on).unwrap();

            let output = std::thread::scope(|scope| {
                let on = scope.spawn(|| computer.service("on"));
                let deadline = Instant::now() + DEADLINE;
                while !computer.calls().contains("--user stop") && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
                drop(running);
                on.join().unwrap()
            });

            let stderr = text(&output.stderr);
            let calls = computer.calls();
            assert_eq!(output.status.code(), Some(1), "{folder}: {stderr}");
            assert_eq!(stderr.lines().count(), 1, "{folder}: {stderr}");
            assert!(stderr.contains("no such program"), "{folder}: {stderr}");
            assert_eq!(std::fs::read_to_string(computer.unit()).unwrap(), earlier);
            assert!(
                calls.ends_with("earlier service started\n"),
                "{folder}: {calls}"
            );
        }
    }

    #[test]
    fn a_failing_first_start_installs_nothing() {
        let computer = Computer::new(
            r#"case "$*" in
*ActiveState*) echo inactive;;
"--user start"*) echo 'no such program' >&2; exit 1;;
esac"#,
            "no",
        );

        let output = computer.service("on");

        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(stderr.contains("no such program"), "{stderr}");
        assert!(!computer.unit().exists());
    }

    const RUNS_THE_NEW_CORE: &str = r#"unit="$XDG_CONFIG_HOME/systemd/user/crewdeck.service"
computer="$XDG_CONFIG_HOME/.."
case "$*" in
*ActiveState*) cat "$computer/state";;
*UnitFileState*) [ -e "$unit" ] && echo enabled;;
"--user stop"*) echo inactive > "$computer/state";;
"--user start"*)
  if grep -q /earlier/ "$unit"; then
    echo active > "$computer/state"
    echo earlier service started >> "$computer/calls"
  else
    eval "timeout 20 $(sed -n 's/^ExecStart=://p' "$unit")" 2>&1 | while read -r line; do
      echo "$(date +%s.%N) $line" >> "$computer/journal"
    done
    echo activating > "$computer/state"
  fi;;
esac
exit 0"#;

    const JOURNAL: &str = r#"for word in "$@"; do
  case "$word" in --since=@*) since="${word#--since=@}";; esac
done
awk -v since="$since" '$1 >= since { sub(/^[^ ]+ /, ""); print }' "$XDG_CONFIG_HOME/../journal""#;

    fn computer_with_a_newer_database(state: &str, journal: &str) -> Computer {
        let computer = Computer::new(RUNS_THE_NEW_CORE, "no");
        computer.add_program("journalctl", journal);
        std::fs::write(computer.path("state"), state).expect("state");
        std::fs::write(computer.path("journal"), "1 a line from before\n").expect("journal file");
        let data = computer.path("data");
        std::fs::create_dir(&data).expect("data folder");
        rusqlite::Connection::open(data.join(crewdeck_core::DB_FILE))
            .expect("database")
            .pragma_update(None, "user_version", 9999)
            .expect("database version");
        computer
    }

    #[test]
    fn a_core_that_ends_early_brings_the_earlier_service_back() {
        for (journal, readable) in [(JOURNAL, true), ("exit 1", false)] {
            let computer = computer_with_a_newer_database("active", journal);
            let earlier = computer.install_earlier_service(&computer.path("data"));

            let output = computer.service("on");

            let stderr = text(&output.stderr);
            let calls = computer.calls();
            assert_eq!(output.status.code(), Some(1), "{stderr}");
            assert_eq!(stderr.lines().count(), 1, "{stderr}");
            assert_eq!(
                stderr.contains("database schema version 9999 is newer than this build supports"),
                readable,
                "{stderr}"
            );
            assert!(!stderr.contains("a line from before"), "{stderr}");
            assert!(
                stderr.contains("journalctl --user -u crewdeck.service"),
                "{stderr}"
            );
            assert!(stderr.contains("the earlier service is back"), "{stderr}");
            assert_eq!(std::fs::read_to_string(computer.unit()).unwrap(), earlier);
            assert!(calls.ends_with("earlier service started\n"), "{calls}");
            let after_failure = calls.split("--user start").nth(1).unwrap();
            assert!(after_failure.contains("--user stop"), "{calls}");
        }
    }

    #[test]
    fn a_first_core_that_ends_early_stays_installed_but_stopped() {
        let computer = computer_with_a_newer_database("inactive", JOURNAL);

        let output = computer.service("on");

        let stderr = text(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.contains("database schema version 9999 is newer than this build supports"),
            "{stderr}"
        );
        assert!(
            stderr.contains("journalctl --user -u crewdeck.service"),
            "{stderr}"
        );
        assert!(stderr.contains("installed but stopped"), "{stderr}");

        let again = text(&computer.service("on").stderr);
        assert!(again.contains("stopped as before"), "{again}");
        let status = text(&computer.service("status").stdout);
        assert!(
            status.starts_with("the service is on, but crewdeck is not running"),
            "{status}"
        );
        assert_eq!(
            std::fs::read_to_string(computer.path("state")).unwrap(),
            "inactive\n"
        );
    }

    #[test]
    fn a_user_without_systemd_gets_one_line_with_its_reason() {
        let computer = Computer::new("echo 'Failed to connect to bus' >&2; exit 1", "no");

        for action in ["on", "off", "status"] {
            let output = computer.service(action);
            let stderr = text(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{action}: {stderr}");
            assert_eq!(stderr.lines().count(), 1, "{action}: {stderr}");
            assert!(
                stderr.contains("systemd does not run services for your user here")
                    && stderr.contains("Failed to connect to bus"),
                "{action}: {stderr}"
            );
        }
        assert!(!computer.unit().exists());
    }

    #[test]
    fn the_line_for_the_administrator_is_printed_and_never_run() {
        for (lingers, printed) in [("no", true), ("yes", false)] {
            let computer = Computer::new(INSTALLED, lingers);

            let output = computer.service("status");

            let stdout = text(&output.stdout);
            assert!(output.status.success(), "{}", text(&output.stderr));
            assert!(stdout.contains("the service is on and running"), "{stdout}");
            assert_eq!(
                stdout.contains("\n  sudo loginctl enable-linger "),
                printed,
                "{stdout}"
            );
            assert_eq!(
                stdout.contains("it starts without a login"),
                !printed,
                "{stdout}"
            );
            assert!(!computer.calls().contains("sudo"), "{}", computer.calls());
        }
    }

    #[test]
    fn turning_off_a_service_that_was_never_on_changes_nothing() {
        let computer = Computer::new(NOT_INSTALLED, "no");

        let output = computer.service("off");

        assert!(output.status.success(), "{}", text(&output.stderr));
        assert_eq!(text(&output.stdout), "the service is already off\n");
        assert!(
            !computer.calls().contains("disable"),
            "{}",
            computer.calls()
        );
        assert!(!Path::new(&computer.path("data")).exists());
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod of_this_computer {
    use std::path::Path;

    use crate::support::run_cli;

    struct TurnOff<'a>(&'a Path);

    impl Drop for TurnOff<'_> {
        fn drop(&mut self) {
            let _ = run_cli(self.0, &["service", "off"]);
        }
    }

    fn printed(data: &Path, args: &[&str]) -> String {
        let output = run_cli(data, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {stderr}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[test]
    #[ignore = "installs a service for the user who runs it; run it by name in a throwaway account"]
    fn the_service_of_this_computer_starts_and_stops_crewdeck() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let control = data.join("cli-control.json");
        assert_eq!(
            printed(&data, &["service", "status"]),
            "the service is off\n"
        );
        let turn_off = TurnOff(&data);

        let on = printed(&data, &["service", "on"]);
        assert!(
            on.starts_with("the service is on: crewdeck runs now with data folder "),
            "{on}"
        );
        assert_eq!(printed(&data, &["hook", "list"]), "No hooks.\n");
        let status = printed(&data, &["service", "status"]);
        assert!(
            status.starts_with("the service is on and running\nservice file: "),
            "{status}"
        );

        let first = std::fs::read(&control).unwrap();
        printed(&data, &["service", "on"]);
        assert_eq!(std::fs::read(&control).unwrap(), first);

        let off = printed(&data, &["service", "off"]);
        assert_eq!(
            off,
            "the service is off: crewdeck is stopped and no longer starts by itself\n"
        );
        assert!(!control.exists());
        assert_eq!(
            printed(&data, &["service", "status"]),
            "the service is off\n"
        );
        drop(turn_off);
    }
}

#[cfg(windows)]
#[test]
fn windows_users_are_sent_to_the_desktop_app() {
    let dir = tempfile::tempdir().unwrap();
    let output = support::run_cli(&dir.path().join("data"), &["service", "on"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("use the desktop app"), "{stderr}");
}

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

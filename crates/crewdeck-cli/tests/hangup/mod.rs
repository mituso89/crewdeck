use std::fs::File;
use std::process::{Child, Command, Stdio};

use crate::processes::{agent_pids, process_running};
use crate::support::wait_for;

const HANGING_STARTUP_FILE: &str = "sh -c 'echo $$ >> \"$HOME/children\"; exec sleep 600'\n";
const LAUNCHER: &str = r#"trap : HUP
sh -c 'echo $$ > "$HOME/cli"; exec "$CLI" --data-dir "$HOME/data" run'
echo $? > "$HOME/status"
"#;
const READY: &str = "press Ctrl-C to stop";
const RUN: &str = "sh launcher.sh";
const RUN_WITH_NOHUP: &str = "nohup sh launcher.sh";

struct Run {
    home: tempfile::TempDir,
    outer: Child,
    #[cfg(target_os = "linux")]
    terminal: Option<std::process::ChildStdin>,
}

impl Run {
    fn without_terminal(shell: &str, line: &str) -> Self {
        let home = home_with_a_hanging_startup_file();
        let screen = File::create(home.path().join("screen")).expect("screen file");
        let outer = command_in(&home, shell, "/bin/sh")
            .args(["-c", line])
            .stdin(Stdio::null())
            .stderr(screen.try_clone().expect("second screen handle"))
            .stdout(screen)
            .spawn()
            .expect("start the run");
        Self {
            home,
            outer,
            #[cfg(target_os = "linux")]
            terminal: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn in_terminal(shell: &str, line: &str, with_agent: bool) -> Self {
        use std::io::Write;

        use serde_json::json;

        use crate::support::{fake_agent_path, immediate_turn, write_script};

        let home = home_with_a_hanging_startup_file();
        let mut command = command_in(&home, shell, "script");
        if with_agent {
            let script = home.path().join("agent-script.json");
            write_script(
                &script,
                "assistant-session",
                &["swe-2-1-medium"],
                &json!([immediate_turn()]),
            );
            let agent = json!([
                fake_agent_path(),
                "--script",
                script,
                "--log",
                home.path().join("agent.jsonl")
            ]);
            command.env("CREWDECK_ASSISTANT_COMMAND", agent.to_string());
        }
        let mut outer = command
            .args(["-qfc", "/bin/bash --norc --noprofile -i", "screen"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the terminal");
        let mut terminal = outer.stdin.take().expect("terminal input");
        writeln!(terminal, "{line}").expect("type the command");
        Self {
            home,
            outer,
            terminal: Some(terminal),
        }
    }

    fn text(&self, name: &str) -> String {
        std::fs::read(self.home.path().join(name))
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    fn output(&self) -> String {
        self.text("screen") + &self.text("nohup.out")
    }

    fn cli(&self) -> Option<u64> {
        self.text("cli").trim().parse().ok()
    }

    fn started_programs(&self) -> Vec<u64> {
        let mut pids: Vec<u64> = self
            .text("children")
            .lines()
            .filter_map(|line| line.parse().ok())
            .collect();
        pids.extend(agent_pids(&self.home.path().join("agent.jsonl")));
        pids
    }

    fn wait_for_the_lookup(&self) {
        wait_for(
            || !self.started_programs().is_empty(),
            "the startup file to start its program",
        );
    }

    fn wait_for_ready(&self) {
        wait_for(|| self.output().contains(READY), "the ready line");
    }

    fn signal(&self, signal: &str) {
        let pid = self.cli().expect("crewdeck-cli pid");
        let status = Command::new("kill")
            .args([signal, &pid.to_string()])
            .status()
            .expect("send a signal");
        assert!(status.success(), "{signal} {pid}");
    }

    #[cfg(target_os = "linux")]
    fn close_terminal(&mut self) {
        self.outer.kill().expect("close the terminal");
        self.outer.wait().expect("wait for the terminal");
        self.terminal = None;
    }

    fn assert_clean_stop(&self, case: &str) {
        wait_for(
            || self.text("status").ends_with('\n'),
            &format!("crewdeck-cli to end ({case})"),
        );
        assert_eq!(self.text("status"), "0\n", "{case}: {}", self.output());
        assert!(
            self.home.path().join("data").is_dir(),
            "{case}: the run made no data folder"
        );
        assert!(
            !self.home.path().join("data/cli-control.json").exists(),
            "{case}: the control file is left"
        );
        let started = self.started_programs();
        assert!(!started.is_empty(), "{case}: no program was started");
        wait_for(
            || !started.iter().any(|pid| process_running(*pid)),
            &format!("the started programs {started:?} to end ({case})"),
        );
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.outer.kill();
        let _ = self.outer.wait();
        for pid in self.cli().into_iter().chain(self.started_programs()) {
            if process_running(pid) {
                let _ = Command::new("kill")
                    .args(["-KILL", &pid.to_string()])
                    .status();
            }
        }
    }
}

fn home_with_a_hanging_startup_file() -> tempfile::TempDir {
    let home = tempfile::tempdir().expect("home");
    for (name, content) in [
        (".bash_profile", HANGING_STARTUP_FILE),
        (".zshrc", HANGING_STARTUP_FILE),
        ("launcher.sh", LAUNCHER),
    ] {
        std::fs::write(home.path().join(name), content).expect("home file");
    }
    home
}

fn command_in(home: &tempfile::TempDir, shell: &str, program: &str) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(home.path())
        .env_clear()
        .env("CLI", env!("CARGO_BIN_EXE_crewdeck-cli"))
        .env("HOME", home.path())
        .env("PATH", "/usr/bin:/bin")
        .env("SHELL", shell)
        .env("TERM", "xterm");
    command
}

fn assert_a_signal_during_the_lookup_stops_the_run(shell: &str, signal: &str) {
    let run = Run::without_terminal(shell, RUN);
    run.wait_for_the_lookup();

    run.signal(signal);

    run.assert_clean_stop(shell);
    assert!(!run.output().contains(READY), "{}", run.output());
    assert!(
        run.output().contains("crewdeck core stopped"),
        "{}",
        run.output()
    );
}

#[test]
fn a_hangup_signal_during_a_hanging_bash_startup_file_stops_the_run() {
    assert_a_signal_during_the_lookup_stops_the_run("/bin/bash", "-HUP");
}

#[test]
fn a_hangup_signal_during_a_hanging_zsh_startup_file_stops_the_run() {
    assert_a_signal_during_the_lookup_stops_the_run("/bin/zsh", "-HUP");
}

#[test]
fn a_termination_signal_before_the_ready_line_stops_the_run() {
    assert_a_signal_during_the_lookup_stops_the_run("/bin/bash", "-TERM");
}

#[test]
fn a_termination_signal_after_the_ready_line_stops_the_run() {
    let run = Run::without_terminal("/bin/bash", RUN);
    run.wait_for_ready();

    run.signal("-TERM");

    run.assert_clean_stop("after the ready line");
}

#[test]
fn a_run_started_with_nohup_ignores_the_hangup_signal() {
    let run = Run::without_terminal("/bin/bash", RUN_WITH_NOHUP);
    run.wait_for_the_lookup();

    run.signal("-HUP");

    run.wait_for_ready();
    run.signal("-HUP");
    run.signal("-INT");
    run.assert_clean_stop("nohup");
}

#[cfg(target_os = "linux")]
fn assert_closing_the_terminal_during_the_lookup_stops_the_run(shell: &str) {
    let mut run = Run::in_terminal(shell, RUN, false);
    run.wait_for_the_lookup();

    run.close_terminal();

    run.assert_clean_stop(shell);
}

#[cfg(target_os = "linux")]
#[test]
fn closing_the_terminal_during_a_hanging_bash_startup_file_stops_the_run() {
    assert_closing_the_terminal_during_the_lookup_stops_the_run("/bin/bash");
}

#[cfg(target_os = "linux")]
#[test]
fn closing_the_terminal_during_a_hanging_zsh_startup_file_stops_the_run() {
    assert_closing_the_terminal_during_the_lookup_stops_the_run("/bin/zsh");
}

#[cfg(target_os = "linux")]
#[test]
fn closing_the_terminal_after_the_ready_line_stops_the_run() {
    let mut run = Run::in_terminal("/bin/bash", RUN, true);
    run.wait_for_ready();

    run.close_terminal();

    run.assert_clean_stop("after the ready line");
}

#[cfg(target_os = "linux")]
fn assert_the_run_outlives_its_terminal(line: &str) {
    let mut run = Run::in_terminal("/bin/zsh", line, false);
    run.wait_for_the_lookup();

    run.close_terminal();

    run.wait_for_ready();
    run.signal("-INT");
    run.assert_clean_stop(line);
}

#[cfg(target_os = "linux")]
#[test]
fn a_foreground_run_started_with_nohup_outlives_its_terminal() {
    assert_the_run_outlives_its_terminal(RUN_WITH_NOHUP);
}

#[cfg(target_os = "linux")]
#[test]
fn a_background_run_started_with_nohup_outlives_its_terminal() {
    assert_the_run_outlives_its_terminal(&format!("{RUN_WITH_NOHUP} &"));
}

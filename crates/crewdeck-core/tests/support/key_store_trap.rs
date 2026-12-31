use std::os::unix::net::UnixListener;
use std::process::Command;
use std::sync::mpsc::channel;

const ALONE: &str = "CREWDECK_TEST_RUNS_ALONE";
const IN_MEMORY: &str = "CREWDECK_TEST_KEYS_IN_MEMORY";

pub struct Outcome {
    pub passed: bool,
    pub key_store_was_asked: bool,
    pub output: String,
}

pub fn assert_runs_alone() {
    assert!(
        std::env::var_os(ALONE).is_some(),
        "only the tests of this file may start this one"
    );
}

pub fn run_alone(test: &str, keys_in_memory: bool) -> Outcome {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("bus");
    let listener = UnixListener::bind(&socket).unwrap();
    let (asked, was_asked) = channel();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            if asked.send(()).is_err() {
                return;
            }
            drop(connection);
        }
    });
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", test, "--nocapture"])
        .env(ALONE, "1")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", socket.display()),
        )
        .env_remove(IN_MEMORY);
    if keys_in_memory {
        command.env(IN_MEMORY, "1");
    }
    let output = command.output().unwrap();
    Outcome {
        passed: output.status.success(),
        key_store_was_asked: was_asked.try_recv().is_ok(),
        output: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

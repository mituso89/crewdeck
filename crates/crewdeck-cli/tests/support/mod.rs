use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

pub const DEADLINE: Duration = Duration::from_secs(60);

pub struct CoreRun {
    pub child: Child,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
}

impl CoreRun {
    pub fn stdout(&self) -> String {
        std::fs::read_to_string(&self.stdout_path).unwrap_or_default()
    }

    pub fn stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }
}

impl Drop for CoreRun {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn cli_command(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crewdeck-cli"));
    command
        .arg("--data-dir")
        .arg(data_dir)
        .env_remove(crewdeck_types::AGENT_SESSION_VAR)
        .env("CREWDECK_TEST_KEYS_IN_MEMORY", "1")
        .env("CREWDECK_TEST_POLICY_FILE", data_dir.join("policy.json"))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    command
}

pub fn run_cli(data_dir: &Path, args: &[&str]) -> Output {
    let mut command = cli_command(data_dir);
    command.args(args);
    run_command(command, DEADLINE, "crewdeck-cli")
}

pub fn run_command(mut command: Command, timeout: Duration, description: &str) -> Output {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn bounded command");
    let mut stdout_pipe = child.stdout.take().expect("stdout pipe");
    let mut stderr_pipe = child.stderr.take().expect("stderr pipe");
    let stdout_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout_pipe.read_to_end(&mut bytes).map(|_| bytes)
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stderr_pipe.read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                timed_out = true;
                let _ = child.kill();
                break child.wait().expect("wait for killed command");
            }
            Err(error) => panic!("could not poll {description}: {error}"),
        }
    };
    let stdout = stdout_reader
        .join()
        .expect("join stdout reader")
        .expect("read stdout");
    let stderr = stderr_reader
        .join()
        .expect("join stderr reader")
        .expect("read stderr");
    if timed_out {
        panic!(
            "timed out waiting for {description} after {}s\nstdout:\n{}\nstderr:\n{}",
            timeout.as_secs(),
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
    }
    Output {
        status,
        stdout,
        stderr,
    }
}

fn run_status(mut command: Command, timeout: Duration, description: &str) -> ExitStatus {
    command.stdin(Stdio::null());
    let mut child = command.spawn().expect("spawn bounded status command");
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "timed out waiting for {description} after {}s",
                    timeout.as_secs()
                );
            }
            Err(error) => panic!("could not poll {description}: {error}"),
        }
    }
}

pub fn init_repo(repo: &Path) {
    std::fs::create_dir_all(repo).expect("repo dir");
    run_git(repo, &["init", "-b", "main"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("README.md"), "demo\n").expect("write readme");
    run_git(repo, &["add", "README.md"]);
    run_git(
        repo,
        &[
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "initial",
        ],
    );
}

pub fn run_git(repo: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    command.current_dir(repo).args(args);
    let output = run_command(command, DEADLINE, &format!("git {args:?}"));
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn git_output(repo: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.current_dir(repo).args(args);
    let output = run_command(command, DEADLINE, &format!("git {args:?}"));
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn write_script(path: &Path, session_id: &str, models: &[&str], turns: &Value) {
    let script = json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":session_id},
        "configOptions": [{
            "id":"model",
            "name":"Model",
            "type":"select",
            "currentValue":models.first(),
            "options":models.iter().map(|model| json!({"value":model,"name":model})).collect::<Vec<_>>()
        }],
        "sessionLoad": {"requirePrompt": true},
        "turns": turns
    });
    std::fs::write(
        path,
        serde_json::to_string_pretty(&script).expect("script json"),
    )
    .expect("write script");
}

pub fn immediate_turn() -> Value {
    json!({"steps":[],"response":{"stopReason":"end_turn","usage":null}})
}

pub fn start_core(
    dir: &Path,
    data_dir: &Path,
    assistant_turns: &Value,
    crew_turns: &Value,
) -> CoreRun {
    start_core_with_crew_models(
        dir,
        data_dir,
        assistant_turns,
        crew_turns,
        &["swe-2-1-medium"],
    )
}

pub fn start_core_with_crew_models(
    dir: &Path,
    data_dir: &Path,
    assistant_turns: &Value,
    crew_turns: &Value,
    crew_models: &[&str],
) -> CoreRun {
    let command = scripted_core_command(dir, data_dir, assistant_turns, crew_turns, crew_models);
    let core = start_command(dir, command);
    wait_for_ready(&core);
    core
}

pub fn scripted_core_command(
    dir: &Path,
    data_dir: &Path,
    assistant_turns: &Value,
    crew_turns: &Value,
    crew_models: &[&str],
) -> Command {
    let assistant_script = dir.join("assistant-script.json");
    let crew_script = dir.join("crew-script.json");
    write_script(
        &assistant_script,
        "assistant-session",
        &["swe-2-1-medium", "sonnet"],
        assistant_turns,
    );
    write_script(&crew_script, "crew-session", crew_models, crew_turns);
    core_command(dir, data_dir)
}

pub fn core_command(dir: &Path, data_dir: &Path) -> Command {
    let assistant_script = dir.join("assistant-script.json");
    let crew_script = dir.join("crew-script.json");
    let assistant_log = dir.join("assistant.jsonl");
    let crew_log = dir.join("crew.jsonl");
    let fake = fake_agent_path();
    let assistant_command = serde_json::to_string(&json!([
        fake.to_string_lossy(),
        "--script",
        assistant_script.to_string_lossy(),
        "--log",
        assistant_log.to_string_lossy()
    ]))
    .expect("assistant command json");
    let crew_command = serde_json::to_string(&json!([
        fake.to_string_lossy(),
        "--script",
        crew_script.to_string_lossy(),
        "--log",
        crew_log.to_string_lossy()
    ]))
    .expect("crew command json");
    let mut command = cli_command(data_dir);
    command
        .arg("run")
        .env("CREWDECK_ASSISTANT_COMMAND", assistant_command)
        .env("CREWDECK_CREW_COMMAND", crew_command);
    command
}

pub fn start_command(dir: &Path, mut command: Command) -> CoreRun {
    let stdout_path = dir.join("core.stdout");
    let stderr_path = dir.join("core.stderr");
    let stdout = File::create(&stdout_path).expect("core stdout file");
    let stderr = File::create(&stderr_path).expect("core stderr file");
    let child = command
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .expect("start core");
    CoreRun {
        child,
        stdout_path,
        stderr_path,
    }
}

pub fn wait_for_ready(core: &CoreRun) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if core.stdout().contains("press Ctrl-C to stop") {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "the core did not become ready\nstdout:\n{}\nstderr:\n{}",
        core.stdout(),
        core.stderr()
    );
}

pub fn wait_for(predicate: impl Fn() -> bool, description: &str) {
    let deadline = Instant::now() + DEADLINE;
    while Instant::now() < deadline {
        if predicate() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for {description}");
}

pub fn read_log_lines(path: &Path) -> Vec<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn mcp_results(lines: &[Value], tool: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|line| line["type"] == "mcpResult" && line["tool"] == tool)
        .cloned()
        .collect()
}

pub fn received_prompts(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/prompt")
        .filter_map(|line| {
            line["message"]["params"]["prompt"]
                .as_array()
                .and_then(|prompt| prompt.first())
                .and_then(|part| part["text"].as_str())
                .map(str::to_owned)
        })
        .collect()
}

fn build_args(profile_dir: &Path, package: &str, program: &str) -> Vec<String> {
    let mut args = vec![
        "build".to_owned(),
        "--locked".to_owned(),
        "-p".to_owned(),
        package.to_owned(),
        "--bin".to_owned(),
        program.to_owned(),
    ];
    if let Some(profile) = profile_dir.file_name().and_then(|name| name.to_str())
        && profile != "debug"
    {
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
    }
    args
}

pub fn fake_agent_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_fake("crewdeck-acp", "crewdeck-fake-acp-agent"))
        .clone()
}

pub fn build_fake(package: &str, program: &str) -> PathBuf {
    let exe = std::env::current_exe().expect("current test executable");
    let exe_dir = exe.parent().expect("test executable directory");
    let profile_dir = if exe_dir.file_name().is_some_and(|name| name == "deps") {
        exe_dir.parent().expect("test executable profile directory")
    } else if exe_dir.file_name().is_some_and(|name| name == "out") {
        exe_dir
            .ancestors()
            .nth(4)
            .expect("test executable profile directory")
    } else {
        exe_dir
            .parent()
            .and_then(Path::parent)
            .expect("test executable profile directory")
    };
    let binary = profile_dir.join(format!("{program}{}", std::env::consts::EXE_SUFFIX));
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()));
    command
        .current_dir(workspace)
        .args(build_args(profile_dir, package, program));
    let status = run_status(command, Duration::from_secs(600), "the fake agent build");
    assert!(status.success(), "fake agent build failed");
    binary
}

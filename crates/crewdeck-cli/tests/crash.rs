#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

#[cfg(unix)]
mod hangup;
#[path = "crash/moving.rs"]
mod moving;
mod processes;
mod support;

use std::path::Path;

use crewdeck_store::Reader;
use crewdeck_types::{SessionState, TaskEventKind};
use serde_json::{Value, json};
use support::{
    git_output, immediate_turn, init_repo, read_log_lines, received_prompts, run_cli, run_git,
    start_core, wait_for,
};

fn script_json(session_id: &str, turns: &Value) -> Value {
    json!({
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
            "currentValue":"swe-2-1-medium",
            "options":[{"value":"swe-2-1-medium","name":"swe-2-1-medium"}]
        }],
        "sessionLoad": {"requirePrompt": true},
        "turns": turns
    })
}

fn write_script_value(path: &Path, script: &Value) {
    std::fs::write(
        path,
        serde_json::to_string_pretty(script).expect("script json"),
    )
    .expect("write script");
}

fn start_core_with(dir: &Path, data_dir: &Path, extra_env: &[(&str, &str)]) -> support::CoreRun {
    let assistant_script = dir.join("assistant-script.json");
    let crew_script = dir.join("crew-script.json");
    let assistant_log = dir.join("assistant.jsonl");
    let crew_log = dir.join("crew.jsonl");
    let fake = support::fake_agent_path();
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
    let stdout_path = dir.join("core.stdout");
    let stderr_path = dir.join("core.stderr");
    let stdout = std::fs::File::create(&stdout_path).expect("core stdout file");
    let stderr = std::fs::File::create(&stderr_path).expect("core stderr file");
    let mut command = support::cli_command(data_dir);
    command
        .arg("run")
        .env("CREWDECK_ASSISTANT_COMMAND", assistant_command)
        .env("CREWDECK_CREW_COMMAND", crew_command);
    for (name, value) in extra_env {
        command.env(name, value);
    }
    let child = command
        .stdin(std::process::Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .expect("start core");
    let core = support::CoreRun {
        child,
        stdout_path,
        stderr_path,
    };
    support::wait_for_ready(&core);
    core
}

fn wait_for_file(path: &Path, description: &str) {
    wait_for(|| path.exists(), description);
}

fn agent_pids(dir: &Path) -> Vec<u64> {
    ["assistant.jsonl", "crew.jsonl"]
        .into_iter()
        .flat_map(|log| processes::agent_pids(&dir.join(log)))
        .collect()
}

fn kill_core(core: &mut support::CoreRun, dir: &Path) {
    core.child.kill().expect("kill the core");
    core.child.wait().expect("wait for the core");
    let deadline = std::time::Instant::now() + support::DEADLINE;
    let pids = agent_pids(dir);
    loop {
        let running: Vec<u64> = pids
            .iter()
            .copied()
            .filter(|pid| processes::process_running(*pid))
            .collect();
        if running.is_empty() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            for pid in &running {
                let pid_text = pid.to_string();
                if cfg!(windows) {
                    let _ = std::process::Command::new("taskkill")
                        .args(["/F", "/PID", &pid_text])
                        .status();
                } else {
                    let _ = std::process::Command::new("kill")
                        .args(["-9", &pid_text])
                        .status();
                }
            }
            panic!("fake agent processes still running after the core died: {running:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn create_spawn_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"create hello.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn settle_done_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"hello.txt was committed"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn settle_done_turn_for(task_id: &str) -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":task_id,
                "outcome":"done",
                "reason":"hello.txt was committed"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_commit_turn() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
            {"type":"run","program":"git","args":["add","hello.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add hello.txt"
            ]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed hello.txt"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn say(data: &Path, repo: &Path, text: &str) -> String {
    let repo = repo.to_string_lossy().into_owned();
    let output = run_cli(data, &["say", text, "--project", &repo]);
    assert!(
        output.status.success(),
        "say failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .split_whitespace()
        .nth(2)
        .expect("message id in say output")
        .to_owned()
}

fn quick_care(data: &Path, repo: &Path) {
    let repo = repo.to_string_lossy().into_owned();
    let output = run_cli(data, &["care", "quick", "--project", &repo]);
    assert!(
        output.status.success(),
        "care failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn answer(data: &Path, card_id: &str, choice: &str) {
    let output = run_cli(data, &["answer", card_id, choice]);
    assert!(
        output.status.success(),
        "answer failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tasks_json(data: &Path) -> Vec<Value> {
    let output = run_cli(data, &["tasks", "--json"]);
    assert!(
        output.status.success(),
        "tasks failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("tasks json")
}

fn cards_json(data: &Path) -> Vec<Value> {
    let output = run_cli(data, &["cards", "--json"]);
    assert!(
        output.status.success(),
        "cards failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cards json")
}

fn reader(data: &Path) -> Reader {
    Reader::open(data.join(crewdeck_core::DB_FILE)).expect("read-only store")
}

fn task_id(data: &Path) -> String {
    tasks_json(data)
        .first()
        .and_then(|task| task["id"].as_str())
        .expect("a task")
        .to_owned()
}

fn events_json(data: &Path, task: &str) -> Vec<crewdeck_types::TaskEvent> {
    reader(data)
        .events(task.parse().expect("task id"))
        .expect("events")
}

struct FakeGh {
    state: std::path::PathBuf,
    log: std::path::PathBuf,
    search_path: std::ffi::OsString,
}

impl FakeGh {
    fn install(dir: &Path, repo: &Path) -> Self {
        const ORIGIN: &str = "https://github.com/acme/demo.git";
        let remote = dir.join("origin.git");
        run_git(dir, &["init", "-q", "--bare", "origin.git"]);
        run_git(repo, &["remote", "add", "origin", ORIGIN]);
        run_git(
            repo,
            &[
                "config",
                &format!("url.{}.insteadOf", remote.display()),
                ORIGIN,
            ],
        );
        run_git(repo, &["push", "-q", "origin", "main"]);
        let bin = dir.join("gh-bin");
        std::fs::create_dir_all(&bin).expect("gh dir");
        let state = dir.join("gh-state.json");
        let log = dir.join("gh-log.jsonl");
        std::fs::write(&state, json!({ "remote": remote }).to_string()).expect("gh state");
        std::fs::write(
            bin.join("crewdeck-fake-gh-config.json"),
            json!({ "state": state, "log": log }).to_string(),
        )
        .expect("gh config");
        let program = bin.join(format!("gh{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(
            support::build_fake("crewdeck-forge", "crewdeck-fake-gh"),
            &program,
        )
        .expect("copy fake gh");
        let mut paths = vec![bin];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        Self {
            state,
            log,
            search_path: std::env::join_paths(paths).expect("search path"),
        }
    }

    fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(&self.state).expect("gh state"))
            .expect("gh state json")
    }

    pub fn set(&self, field: &str, value: Value) {
        let mut state = self.state();
        state[field] = value;
        let next = self.state.with_extension("next");
        std::fs::write(&next, state.to_string()).expect("next gh state");
        std::fs::rename(next, &self.state).expect("gh state");
    }

    pub fn set_pr(&self, field: &str, value: Value) {
        let mut state = self.state();
        state["prs"][0][field] = value;
        let next = self.state.with_extension("next");
        std::fs::write(&next, state.to_string()).expect("next gh state");
        std::fs::rename(next, &self.state).expect("gh state");
    }

    fn commands(&self, name: &str) -> usize {
        read_log_lines(&self.log)
            .iter()
            .filter(|line| line["args"][0] == "pr" && line["args"][1] == name)
            .count()
    }
}

struct CrashFixture {
    dir: tempfile::TempDir,
    data: std::path::PathBuf,
    repo: std::path::PathBuf,
    marker: std::path::PathBuf,
    gh: Option<FakeGh>,
}

impl CrashFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let marker = dir.path().join("crash.marker");
        Self {
            dir,
            data,
            repo,
            marker,
            gh: None,
        }
    }

    fn with_pull_requests() -> Self {
        let mut fixture = Self::new();
        fixture.gh = Some(FakeGh::install(fixture.dir.path(), &fixture.repo));
        fixture
    }

    fn gh(&self) -> &FakeGh {
        self.gh.as_ref().expect("fake gh")
    }

    fn env<'a>(&'a self, point: Option<&'a str>) -> Vec<(&'a str, &'a str)> {
        let mut env = Vec::new();
        if let Some(point) = point {
            env.push(("CREWDECK_CRASH_POINT", point));
            env.push((
                "CREWDECK_CRASH_MARKER",
                self.marker.to_str().expect("marker path"),
            ));
        }
        if let Some(gh) = &self.gh {
            env.push(("PATH", gh.search_path.to_str().expect("search path")));
        }
        env
    }

    fn start_crashing(
        &self,
        point: &str,
        assistant_turns: &Value,
        crew_turns: &Value,
    ) -> support::CoreRun {
        write_script_value(
            &self.dir.path().join("assistant-script.json"),
            &script_json("assistant-session", assistant_turns),
        );
        write_script_value(
            &self.dir.path().join("crew-script.json"),
            &script_json("crew-session", crew_turns),
        );
        let core = start_core_with(self.dir.path(), &self.data, &self.env(Some(point)));
        quick_care(&self.data, &self.repo);
        core
    }

    fn restart(&self, assistant_script: &Value, crew_script: &Value) -> support::CoreRun {
        write_script_value(
            &self.dir.path().join("assistant-script.json"),
            assistant_script,
        );
        write_script_value(&self.dir.path().join("crew-script.json"), crew_script);
        start_core_with(self.dir.path(), &self.data, &self.env(None))
    }

    fn restart_crashing(
        &self,
        point: &str,
        assistant_script: &Value,
        crew_script: &Value,
    ) -> support::CoreRun {
        write_script_value(
            &self.dir.path().join("assistant-script.json"),
            assistant_script,
        );
        write_script_value(&self.dir.path().join("crew-script.json"), crew_script);
        start_core_with(self.dir.path(), &self.data, &self.env(Some(point)))
    }

    fn wait_crash_and_kill(&self, core: &mut support::CoreRun) {
        wait_for_file(&self.marker, "the crash point marker");
        kill_core(core, self.dir.path());
    }

    fn assistant_script(&self, turns: &Value) -> Value {
        script_json("assistant-session", turns)
    }

    fn crew_script(&self, turns: &Value) -> Value {
        script_json("crew-session", turns)
    }
}

fn wait_for_merge_card(data: &Path) -> Value {
    wait_for(|| !cards_json(data).is_empty(), "the merge card");
    let cards = cards_json(data);
    assert_eq!(cards.len(), 1, "{cards:?}");
    cards.into_iter().next().expect("card")
}

fn task_commit_count(repo: &Path) -> usize {
    git_output(repo, &["log", "--format=%s", "main"])
        .lines()
        .filter(|line| *line == "Add hello.txt")
        .count()
}

fn local_merged_events(data: &Path, task: &str) -> usize {
    events_json(data, task)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
        .count()
}

#[test]
fn crash_mid_spawn_before_record_recovers_exactly_once() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core =
        fixture.start_crashing("crew.spawn.before-record", &assistant_turns, &crew_turns);
    let message_id = say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            create_spawn_turn(),
            settle_done_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([crew_commit_turn(), immediate_turn()])),
    );
    let card = wait_for_merge_card(&fixture.data);
    assert_eq!(card["purpose"], "merge", "{card:?}");

    let tasks = tasks_json(&fixture.data);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    let worktrees = std::fs::read_dir(fixture.data.join("worktrees"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(worktrees, 1, "exactly one worktree");
    let crew_lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
    let prompts = received_prompts(&crew_lines);
    assert_eq!(
        prompts.len(),
        1,
        "the opening prompt exactly once: {prompts:?}"
    );
    assert!(prompts[0].contains("create hello.txt"), "{}", prompts[0]);
    let assistant_lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let creations = support::mcp_results(&assistant_lines, "create_task");
    assert_eq!(
        creations.len(),
        2,
        "create_task ran once per process: {creations:?}"
    );
    assert_eq!(creations[0]["result"]["structuredContent"]["created"], true);
    assert_eq!(
        creations[1]["result"]["structuredContent"]["created"],
        false
    );

    drop(store_reader);
    let connection =
        rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("open db");
    let (ack, attempts, reply): (Option<i64>, i64, Option<String>) = connection
        .query_row(
            "SELECT acknowledged_at_ms, delivery_attempts, reply FROM inbox_messages WHERE id = ?1",
            [message_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("user message row");
    assert!(ack.is_some(), "the user message is acknowledged once");
    assert_eq!(
        attempts, 2,
        "delivered once before and once after the crash"
    );
    assert!(reply.is_some(), "the acknowledgement carries a reply");
    drop(connection);
    drop(core);
}

#[test]
fn a_crash_mid_worktree_creation_recreates_the_clean_partial_worktree() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core =
        fixture.start_crashing("git.worktree.before-marker", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let id = task_id(&fixture.data);
    let partial = fixture.data.join("worktrees").join(&id);
    assert!(partial.is_dir(), "the crash left a partial worktree");
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            create_spawn_turn(),
            settle_done_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([crew_commit_turn(), immediate_turn()])),
    );
    let card = wait_for_merge_card(&fixture.data);
    assert_eq!(card["purpose"], "merge", "{card:?}");

    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    let partial = std::fs::canonicalize(partial).expect("canonical worktree path");
    assert_eq!(
        sessions[0].worktree_path.as_deref(),
        Some(partial.to_string_lossy().as_ref())
    );
    let worktrees = std::fs::read_dir(fixture.data.join("worktrees"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(worktrees, 1, "exactly one worktree");
    let crew_lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
    let prompts = received_prompts(&crew_lines);
    assert_eq!(
        prompts.len(),
        1,
        "the opening prompt exactly once: {prompts:?}"
    );
    drop(store_reader);
    drop(core);
}

#[test]
fn a_crash_mid_worktree_creation_leaves_changed_work_and_tells_the_assistant() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core =
        fixture.start_crashing("git.worktree.before-marker", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let id = task_id(&fixture.data);
    let partial = fixture.data.join("worktrees").join(&id);
    assert!(partial.is_dir(), "the crash left a partial worktree");
    std::fs::write(partial.join("keep-me.txt"), "not crewdeck work\n").expect("write kept file");
    run_git(&partial, &["add", "keep-me.txt"]);
    run_git(
        &partial,
        &[
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "Keep this work",
        ],
    );
    let kept_head = git_output(&partial, &["rev-parse", "HEAD"]);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            create_spawn_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([crew_commit_turn(), immediate_turn()])),
    );
    wait_for(
        || {
            let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
            post_restart_mcp_results(&lines, "spawn_crewmate").len() == 1
        },
        "the retried spawn tool result",
    );
    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let spawns = post_restart_mcp_results(&lines, "spawn_crewmate");
    let result = serde_json::to_string(&spawns[0]["result"]).expect("spawn result json");
    assert!(
        result.contains("stopped partway"),
        "the assistant is told why creation stopped: {result}"
    );
    assert!(
        result.contains("commits beyond the recorded base"),
        "the assistant is told why cleanup was refused: {result}"
    );
    assert!(
        result.contains("everything was left untouched"),
        "the assistant is told the artifact was preserved: {result}"
    );

    assert_eq!(git_output(&partial, &["rev-parse", "HEAD"]), kept_head);
    assert_eq!(
        std::fs::read_to_string(partial.join("keep-me.txt")).expect("kept file"),
        "not crewdeck work\n"
    );
    let store_reader = reader(&fixture.data);
    assert!(
        store_reader
            .sessions(id.parse().expect("task id"))
            .expect("sessions")
            .is_empty(),
        "no crewmate session was created"
    );
    let worktrees = std::fs::read_dir(fixture.data.join("worktrees"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(worktrees, 1, "the partial worktree is the only worktree");
    drop(store_reader);
    drop(core);
}

#[test]
fn an_assistant_crash_before_ack_redelivers_with_the_completed_steer_listed() {
    let fixture = CrashFixture::new();
    let steer_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Fix the login page",
                "brief":"make login work"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"fix the login page"
            }},
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "text":"use the new login API"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let assistant_turns = json!([steer_turn, immediate_turn()]);
    let crew_turns = json!([immediate_turn(), immediate_turn(), immediate_turn()]);
    let mut core =
        fixture.start_crashing("assistant.turn.before-ack", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "fix the login page please");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages
                     WHERE recipient_kind = 'assistant' AND acknowledged_at_ms IS NOT NULL",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("count acknowledged assistant messages")
                >= 1
        },
        "the redelivered assistant prompt to be acknowledged",
    );
    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let prompts = post_restart_prompts(&lines);
    assert!(!prompts.is_empty(), "the original message is redelivered");
    assert!(
        prompts[0].contains("steered the crewmate"),
        "the redelivery lists the completed steer: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("use the new login API"),
        "the steer text is listed: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("started a crewmate"),
        "the spawn is listed too: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Do not repeat these actions."),
        "the actions are protected: {}",
        prompts[0]
    );
    assert!(
        !prompts[0].contains("No actions were recorded."),
        "the durable journal survived the process restart: {}",
        prompts[0]
    );
    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1, "the crewmate was not spawned again");
    drop(store_reader);
    drop(core);
}

#[test]
fn an_assistant_crash_before_interrupt_confirmation_reports_it_as_uncertain() {
    let fixture = CrashFixture::new();
    let interrupt_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Fix the login page",
                "brief":"make login work"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"fix the login page"
            }},
            {"type":"mcpCall","tool":"interrupt_crewmate","arguments":{
                "taskId":"{{created.task.id}}"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let waiting_crew_turn = json!({
        "steps":[{"type":"waitForCancel"}],
        "response":{"stopReason":"cancelled","usage":null}
    });
    let assistant_turns = json!([interrupt_turn, immediate_turn()]);
    let crew_turns = json!([waiting_crew_turn, immediate_turn()]);
    let mut core = fixture.start_crashing(
        "assistant.interrupt.before-confirm",
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "fix the login page please");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let id = task_id(&fixture.data);
    let complete_interrupt_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"interrupt_crewmate","arguments":{
                "taskId":id
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            complete_interrupt_turn,
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages
                     WHERE recipient_kind = 'assistant' AND acknowledged_at_ms IS NOT NULL",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("count acknowledged assistant messages")
                >= 1
        },
        "the redelivered assistant prompt to be acknowledged",
    );
    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let prompts = post_restart_prompts(&lines);
    assert!(!prompts.is_empty(), "the original message is redelivered");
    assert!(
        prompts[0].contains("interrupt requested"),
        "the redelivery lists the write-ahead request: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("may have happened"),
        "the unconfirmed interrupt is described as uncertain: {}",
        prompts[0]
    );
    assert!(
        !prompts[0].contains("interrupted the crewmate on task"),
        "the unconfirmed interrupt is not reported as completed: {}",
        prompts[0]
    );
    assert!(
        prompts[0]
            .contains("complete the requested interrupt or recovery only if it did not happen"),
        "the uncertain interrupt must be completed when it did not happen: {}",
        prompts[0]
    );
    assert!(
        !prompts[0].contains("Do not repeat these actions."),
        "uncertain actions must not be protected against repeating: {}",
        prompts[0]
    );
    let post = lines
        .iter()
        .rposition(|line| line["type"] == "start")
        .expect("restart");
    let interrupts = support::mcp_results(&lines[post..], "interrupt_crewmate");
    assert_eq!(
        interrupts.len(),
        1,
        "the assistant completed the interrupt exactly once: {interrupts:?}"
    );
    assert!(
        interrupts[0]["result"]["structuredContent"]["interrupted"] == json!(true),
        "the interrupt succeeded: {interrupts:?}"
    );
    fn post_restart_cancels(dir: &Path) -> usize {
        let crew_lines = read_log_lines(&dir.join("crew.jsonl"));
        let Some(crew_post) = crew_lines.iter().rposition(|line| line["type"] == "start") else {
            return 0;
        };
        crew_lines[crew_post..]
            .iter()
            .filter(|line| {
                line["type"] == "received" && line["message"]["method"] == "session/cancel"
            })
            .count()
    }
    wait_for(
        || post_restart_cancels(fixture.dir.path()) >= 1,
        "the interrupt to reach the recovered crewmate",
    );
    assert_eq!(
        post_restart_cancels(fixture.dir.path()),
        1,
        "the recovered crewmate was actually interrupted exactly once"
    );
    drop(core);
}

#[test]
fn a_crew_prompt_crash_before_ack_is_redelivered_with_context_once() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core = fixture.start_crashing("crew.turn.before-ack", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages
                     WHERE recipient_kind = 'crew_session' AND acknowledged_at_ms IS NOT NULL",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("count acknowledged crew messages")
                == 1
        },
        "the redelivered crew prompt to be acknowledged",
    );
    let crew_lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
    let prompts = post_restart_prompts(&crew_lines);
    assert_eq!(prompts.len(), 1, "redelivered once: {prompts:?}");
    assert!(
        prompts[0].starts_with("An earlier attempt to deliver this message did not finish."),
        "redelivery context: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Check the worktree for work already done before repeating anything."),
        "worktree check instruction: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("create hello.txt and commit it"),
        "the original prompt survives the note: {}",
        prompts[0]
    );
    let id = task_id(&fixture.data);
    let branch_commits = git_output(
        &fixture.repo,
        &["log", "--format=%s", &format!("crewdeck/work/{id}/task")],
    );
    assert_eq!(
        branch_commits
            .lines()
            .filter(|line| *line == "Add hello.txt")
            .count(),
        1,
        "the redelivery neither lost nor duplicated the task commit"
    );
    let connection =
        rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("open db");
    let attempts: i64 = connection
        .query_row(
            "SELECT delivery_attempts FROM inbox_messages WHERE recipient_kind = 'crew_session'",
            [],
            |row| row.get(0),
        )
        .expect("crew delivery attempts");
    assert_eq!(
        attempts, 2,
        "the original and restarted deliveries are counted"
    );
    drop(connection);
    drop(core);
}

#[test]
fn a_crew_prompt_that_never_finishes_stops_the_crewmate_instead_of_looping() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core = fixture.start_crashing("crew.turn.before-ack", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    for _ in 0..2 {
        let _ = std::fs::remove_file(&fixture.marker);
        let mut core = fixture.restart_crashing(
            "crew.turn.before-ack",
            &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
            &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
        );
        fixture.wait_crash_and_kill(&mut core);
        drop(core);
    }

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("was stopped"),
        "the delivery-limited crewmate stopped line",
    );
    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Dead);
    drop(store_reader);
    let crew_lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
    let starts = crew_lines
        .iter()
        .filter(|line| line["type"] == "start")
        .count();
    assert_eq!(
        starts, 3,
        "the fourth delivery does not start a replacement agent"
    );
    let connection =
        rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("open db");
    let (attempts, acknowledged): (i64, Option<i64>) = connection
        .query_row(
            "SELECT delivery_attempts, acknowledged_at_ms FROM inbox_messages
             WHERE recipient_kind = 'crew_session'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("crew delivery attempts");
    assert_eq!(attempts, 3);
    assert_eq!(acknowledged, None);
    let died: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM inbox_messages
             WHERE recipient_kind = 'assistant'
               AND json_extract(body, '$.type') = 'sessionDied'",
            [],
            |row| row.get(0),
        )
        .expect("count session death messages");
    assert_eq!(died, 1, "the assistant is told once");
    drop(connection);
    drop(core);
}

#[test]
fn crash_mid_spawn_after_record_starts_fresh_after_restart() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core = fixture.start_crashing("crew.spawn.after-record", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);
    let crew_log_path = fixture.dir.path().join("crew.jsonl");
    let starts_before_restart = read_log_lines(&crew_log_path)
        .iter()
        .filter(|line| line["type"] == "start")
        .count();

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("resumed crewmate"),
        "the recovered crewmate line",
    );
    wait_for(
        || !post_restart_prompts(&read_log_lines(&crew_log_path)).is_empty(),
        "the stored opening prompt to be delivered",
    );
    assert!(
        !core.stdout().contains("was stopped"),
        "a session that never reached the agent is restarted before any work is repeated"
    );

    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(
        sessions.len(),
        1,
        "the same crewmate row is reused: {sessions:?}"
    );
    assert_eq!(sessions[0].state, SessionState::Active);
    let acp_session_id = sessions[0].acp_session_id.clone();
    drop(store_reader);
    assert_eq!(acp_session_id, "crew-session");
    assert!(
        events_json(&fixture.data, &id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::SessionResumed { .. })),
        "the fresh start is still reported as the crewmate recovery"
    );
    let crew_lines = read_log_lines(&crew_log_path);
    let restart = crew_lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| (line["type"] == "start").then_some(index))
        .nth(starts_before_restart)
        .expect("a restarted crew agent");
    let methods: Vec<_> = crew_lines[restart..]
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str())
        .collect();
    assert!(
        methods.contains(&"session/load"),
        "recovery first tries to load the recorded session: {methods:?}"
    );
    assert!(
        methods.contains(&"session/new"),
        "an unprompted session is replaced exactly once: {methods:?}"
    );
    let prompts = post_restart_prompts(&crew_lines);
    assert_eq!(
        prompts.len(),
        1,
        "the stored opening prompt is delivered once: {prompts:?}"
    );
    assert!(
        prompts[0].contains("create hello.txt and commit it"),
        "the replacement receives the stored opening prompt: {prompts:?}"
    );
    let connection =
        rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("open db");
    let died: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM inbox_messages
             WHERE recipient_kind = 'assistant'
               AND json_extract(body, '$.type') = 'sessionDied'",
            [],
            |row| row.get(0),
        )
        .expect("count session death messages");
    assert_eq!(
        died, 0,
        "no death is reported for a session that never received work"
    );
    drop(connection);
    drop(core);
}

fn drive_to_merge_card(fixture: &CrashFixture, crash_point: Option<&str>) -> support::CoreRun {
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let core = match crash_point {
        Some(point) => fixture.start_crashing(point, &assistant_turns, &crew_turns),
        None => {
            let core = start_core(
                fixture.dir.path(),
                &fixture.data,
                &assistant_turns,
                &crew_turns,
            );
            quick_care(&fixture.data, &fixture.repo);
            core
        }
    };
    say(&fixture.data, &fixture.repo, "add hello.txt");
    core
}

#[test]
fn crash_mid_settle_leaves_one_answerable_merge_card() {
    let fixture = CrashFixture::new();
    let mut core = drive_to_merge_card(&fixture, Some("assistant.settle.after-card"));
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let id = task_id(&fixture.data);
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            settle_done_turn_for(&id),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    let card = wait_for_merge_card(&fixture.data);
    assert_eq!(card["purpose"], "merge", "{card:?}");
    assert_eq!(card["shape"]["kind"], "decision");
    let tasks = tasks_json(&fixture.data);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["state"], "waiting", "{tasks:?}");

    let card_id = card["id"].as_str().expect("card id").to_owned();
    answer(&fixture.data, &card_id, "land");
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to finish",
    );
    assert_eq!(local_merged_events(&fixture.data, &id), 1);
    drop(core);
}

#[test]
fn crash_mid_land_finishes_exactly_once_after_restart() {
    let fixture = CrashFixture::new();
    let mut core = drive_to_merge_card(&fixture, Some("assistant.land.after-merge"));
    let card = wait_for_merge_card(&fixture.data);
    let card_id = card["id"].as_str().expect("card id").to_owned();
    answer(&fixture.data, &card_id, "land");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    let id = task_id(&fixture.data);
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to finish after the restart",
    );
    assert_eq!(
        task_commit_count(&fixture.repo),
        1,
        "main contains the task commit exactly once"
    );
    assert_eq!(
        local_merged_events(&fixture.data, &id),
        1,
        "one LocalMerged event"
    );
    let branch = format!("crewdeck/work/{id}/task");
    let branch_ref = std::process::Command::new("git")
        .current_dir(&fixture.repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("show-ref");
    assert!(!branch_ref.success(), "the task branch is gone");
    assert!(
        !fixture.data.join("worktrees").join(&id).exists()
            && std::fs::read_dir(fixture.data.join("worktrees"))
                .map(|mut entries| entries.next().is_none())
                .unwrap_or(true),
        "the worktree is gone"
    );
    let kept = git_output(
        &fixture.repo,
        &["rev-parse", &format!("refs/crewdeck/kept/{id}")],
    );
    assert!(!kept.is_empty(), "the kept ref is present");
    drop(core);
}

async fn two_finished_tasks(fixture: &CrashFixture) -> Vec<(String, String)> {
    std::fs::create_dir_all(&fixture.data).expect("data folder");
    let store =
        crewdeck_store::Store::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("store");
    let writer = store.writer();
    let repo = crewdeck_git::repo_root(&fixture.repo)
        .await
        .expect("repo root");
    let project = writer
        .create_project("demo", repo.to_string_lossy().into_owned())
        .await
        .expect("project");
    writer
        .set_project_care(project.id, crewdeck_types::CareLevel::Quick)
        .await
        .expect("care");
    let git = crewdeck_git::Git::new(&repo, fixture.data.join("worktrees"));
    let mut finished = Vec::new();
    for name in ["one", "two"] {
        let task = writer
            .create_task(project.id, format!("Add {name}"), "brief")
            .await
            .expect("task");
        writer
            .transition_task(task.id, crewdeck_types::TaskState::Running, None)
            .await
            .expect("running");
        let worktree = git.create_worktree(task.id, "main").await.expect("folder");
        std::fs::write(worktree.path.join(format!("{name}.txt")), name).expect("write");
        run_git(&worktree.path, &["add", "-A"]);
        run_git(
            &worktree.path,
            &[
                "-c",
                "user.name=crewdeck-test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-q",
                "-m",
                &format!("add {name}"),
            ],
        );
        let head = git_output(&worktree.path, &["rev-parse", "HEAD"]);
        finished.push((task.id.to_string(), head));
    }
    store.close().await;
    finished
}

#[tokio::test]
async fn crash_mid_land_of_a_shared_card_finishes_every_task_exactly_once() {
    let fixture = CrashFixture::new();
    let finished = two_finished_tasks(&fixture).await;
    let settles = finished
        .iter()
        .map(|(id, _)| settle_done_turn_for(id)["steps"][0].clone())
        .collect::<Vec<_>>();
    let settle_both = json!({
        "steps": settles,
        "response": {"stopReason":"end_turn","usage":null}
    });
    let mut core = fixture.start_crashing(
        "assistant.land.after-merge",
        &json!([settle_both, immediate_turn(), immediate_turn()]),
        &json!([immediate_turn()]),
    );
    say(&fixture.data, &fixture.repo, "settle them");
    let shared = || {
        cards_json(&fixture.data)
            .into_iter()
            .find(|card| card["together"].is_array())
    };
    wait_for(|| shared().is_some(), "the shared card");
    let card = shared().expect("shared card");
    answer(&fixture.data, card["id"].as_str().expect("id"), "land");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);
    let landed = git_output(&fixture.repo, &["rev-parse", "main"]);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    wait_for(
        || {
            tasks_json(&fixture.data)
                .iter()
                .all(|task| task["state"] == "done")
        },
        "both tasks to finish after the restart",
    );
    assert_eq!(git_output(&fixture.repo, &["rev-parse", "main"]), landed);
    for (id, head) in &finished {
        assert_eq!(local_merged_events(&fixture.data, id), 1);
        run_git(
            &fixture.repo,
            &["merge-base", "--is-ancestor", head, "main"],
        );
        assert!(!fixture.data.join("worktrees").join(id).exists());
    }
    drop(core);
}

#[test]
fn crash_mid_card_answer_acts_on_the_stored_answer_exactly_once() {
    let fixture = CrashFixture::new();
    let mut core = drive_to_merge_card(&fixture, Some("assistant.answer.before-act"));
    let card = wait_for_merge_card(&fixture.data);
    let card_id = card["id"].as_str().expect("card id").to_owned();
    answer(&fixture.data, &card_id, "land");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    let id = task_id(&fixture.data);
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to finish after the restart",
    );
    assert_eq!(
        local_merged_events(&fixture.data, &id),
        1,
        "one LocalMerged event"
    );
    assert_eq!(task_commit_count(&fixture.repo), 1);
    drop(core);
}

#[test]
fn crash_mid_inbox_delivery_redelivers_once_in_order() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([immediate_turn(), immediate_turn()]);
    let mut core =
        fixture.start_crashing("assistant.turn.before-ack", &assistant_turns, &crew_turns);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for_file(&fixture.marker, "the crash point marker");
    say(&fixture.data, &fixture.repo, "and a second note");
    kill_core(&mut core, fixture.dir.path());
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            create_spawn_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || {
            let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
            let starts = lines.iter().filter(|line| line["type"] == "start").count();
            starts >= 2 && received_prompts_after_restart(&lines) >= 2
        },
        "both messages to be prompted after the restart",
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            let unacked: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages WHERE recipient_kind = 'assistant' AND acknowledged_at_ms IS NULL AND json_extract(body, '$.type') = 'userMessage'",
                    [],
                    |row| row.get(0),
                )
                .expect("count unacked");
            unacked == 0
        },
        "both user messages to be acknowledged",
    );

    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let prompts: Vec<String> = post_restart_prompts(&lines)
        .into_iter()
        .filter(|prompt| prompt.contains("The user sent this message"))
        .collect();
    assert_eq!(
        prompts.len(),
        2,
        "one post-restart prompt per user message: {prompts:?}"
    );
    assert!(
        prompts[0].contains("add hello.txt"),
        "the first message is handled first: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("An earlier attempt to handle this message did not finish"),
        "the redelivery wording: {}",
        prompts[0]
    );
    assert!(
        prompts[1].contains("and a second note"),
        "the second message second: {}",
        prompts[1]
    );
    assert!(
        !prompts[1].contains("An earlier attempt to handle this message did not finish"),
        "the second message was never attempted before: {}",
        prompts[1]
    );
    let tasks = tasks_json(&fixture.data);
    assert_eq!(tasks.len(), 1, "no duplicate tasks: {tasks:?}");
    drop(core);
}

fn received_prompts_after_restart(lines: &[Value]) -> usize {
    post_restart_prompts(lines).len()
}

fn post_restart_mcp_results(lines: &[Value], tool: &str) -> Vec<Value> {
    let restart = lines
        .iter()
        .rposition(|line| line["type"] == "start")
        .expect("a restarted agent");
    lines[restart..]
        .iter()
        .filter(|line| line["type"] == "mcpResult" && line["tool"] == tool)
        .cloned()
        .collect()
}

fn post_restart_prompts(lines: &[Value]) -> Vec<String> {
    let restart = lines
        .iter()
        .rposition(|line| line["type"] == "start")
        .expect("a restarted agent");
    lines[restart..]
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

#[test]
fn an_unloadable_crewmate_is_reported_stopped_after_restart() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core = start_core(
        fixture.dir.path(),
        &fixture.data,
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for(
        || {
            let lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
            !received_prompts(&lines).is_empty()
                && tasks_json(&fixture.data)
                    .first()
                    .is_some_and(|task| task["state"] == "running")
        },
        "the crewmate to finish its first turn",
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            let acked: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages WHERE recipient_kind = 'crew_session' AND acknowledged_at_ms IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .expect("count acknowledged crew messages");
            acked >= 1
        },
        "the crewmate opening prompt to be acknowledged",
    );
    kill_core(&mut core, fixture.dir.path());
    drop(core);

    let mut crew_script = fixture.crew_script(&json!([immediate_turn(), immediate_turn()]));
    crew_script["sessionLoad"]["error"] = json!({"code":-32603,"message":"session storage lost"});
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &crew_script,
    );
    wait_for(
        || core.stdout().contains("was stopped"),
        "the crewmate stopped line",
    );
    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Dead);
    let tasks = tasks_json(&fixture.data);
    assert_eq!(
        tasks[0]["state"], "running",
        "task state unchanged: {tasks:?}"
    );
    drop(store_reader);
    let connection =
        rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("open db");
    let mut statement = connection
        .prepare(
            "SELECT body FROM inbox_messages WHERE recipient_kind = 'assistant' AND json_extract(body, '$.type') = 'sessionDied'",
        )
        .expect("prepare session died query");
    let bodies: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .expect("query session died")
        .collect::<Result<_, _>>()
        .expect("session died rows");
    assert_eq!(bodies.len(), 1, "exactly one SessionDied: {bodies:?}");
    assert!(bodies[0].contains("restarted"), "{}", bodies[0]);
    drop(statement);
    drop(connection);
    drop(core);
}

#[test]
fn the_assistant_resumes_its_session_after_a_crash() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([immediate_turn(), immediate_turn()]);
    let mut core = start_core(
        fixture.dir.path(),
        &fixture.data,
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for(
        || {
            let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
            !received_prompts(&lines).is_empty()
        },
        "the first prompt",
    );
    wait_for(
        || !tasks_json(&fixture.data).is_empty(),
        "the task to be created",
    );
    wait_for(
        || {
            let connection = rusqlite::Connection::open(fixture.data.join(crewdeck_core::DB_FILE))
                .expect("open db");
            let acked: i64 = connection
                .query_row(
                    "SELECT COUNT(*) FROM inbox_messages WHERE recipient_kind = 'assistant' AND acknowledged_at_ms IS NOT NULL",
                    [],
                    |row| row.get(0),
                )
                .expect("count acknowledged assistant messages");
            acked >= 1
        },
        "the assistant turn to be acknowledged",
    );
    kill_core(&mut core, fixture.dir.path());
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("assistant resumed its session"),
        "the assistant resume line",
    );
    say(&fixture.data, &fixture.repo, "one more thing");
    wait_for(
        || {
            !post_restart_prompts(&read_log_lines(&fixture.dir.path().join("assistant.jsonl")))
                .is_empty()
        },
        "the post-restart prompt",
    );
    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let post = lines
        .iter()
        .rposition(|line| line["type"] == "start")
        .expect("restart");
    let methods: Vec<_> = lines[post..]
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str())
        .collect();
    assert!(
        methods.contains(&"session/load"),
        "the new process loads the session: {methods:?}"
    );
    assert!(
        !methods.contains(&"session/new"),
        "no fresh session: {methods:?}"
    );
    let loads: Vec<_> = lines[post..]
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .collect();
    assert_eq!(
        loads[0]["message"]["params"]["sessionId"],
        json!("assistant-session")
    );
    let prompts = post_restart_prompts(&lines);
    assert!(
        !prompts[0].starts_with("You are the assistant in crewdeck"),
        "no first-turn preamble on a resumed session: {}",
        prompts[0]
    );
    drop(core);
}

#[test]
fn an_assistant_that_cannot_load_starts_fresh_with_a_summary() {
    let fixture = CrashFixture::new();
    let post_card_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Pick a color",
                "bodyHtml":"<p>which one</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"red","label":"Red"},
                    {"id":"blue","label":"Blue"}
                ]}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let assistant_turns = json!([post_card_turn, immediate_turn(), immediate_turn()]);
    let crew_turns = json!([immediate_turn()]);
    let mut core = start_core(
        fixture.dir.path(),
        &fixture.data,
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for(
        || !cards_json(&fixture.data).is_empty(),
        "the decision card",
    );
    kill_core(&mut core, fixture.dir.path());
    drop(core);

    let mut assistant_script =
        fixture.assistant_script(&json!([immediate_turn(), immediate_turn()]));
    assistant_script["sessionLoad"]["error"] =
        json!({"code":-32603,"message":"session storage lost"});
    let core = fixture.restart(
        &assistant_script,
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("assistant started a fresh session"),
        "the fresh session line",
    );
    say(&fixture.data, &fixture.repo, "where were we");
    wait_for(
        || {
            !post_restart_prompts(&read_log_lines(&fixture.dir.path().join("assistant.jsonl")))
                .is_empty()
        },
        "the post-restart prompt",
    );
    let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
    let prompts = post_restart_prompts(&lines);
    assert!(
        prompts[0].starts_with("You are the assistant in crewdeck"),
        "the fresh session gets the preamble: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Add hello.txt"),
        "open task in summary: {}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("Pick a color"),
        "open card in summary: {}",
        prompts[0]
    );
    let loads = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .count();
    assert_eq!(loads, 3, "transient load failure retries: {lines:?}");
    let activity = reader(&fixture.data).snapshot().expect("snapshot").activity;
    assert!(
        activity.iter().any(|event| {
            event.task_id.is_none()
                && matches!(event.kind, TaskEventKind::AssistantSessionStartedFresh)
        }),
        "the fresh assistant session is durable activity"
    );
    drop(core);
}

#[test]
fn an_open_decision_card_survives_a_crash_and_stays_answerable() {
    let fixture = CrashFixture::new();
    let post_card_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Pick a color",
                "bodyHtml":"<p>which one</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"red","label":"Red"},
                    {"id":"blue","label":"Blue"}
                ]}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let assistant_turns = json!([post_card_turn, immediate_turn(), immediate_turn()]);
    let crew_turns = json!([immediate_turn()]);
    let mut core = start_core(
        fixture.dir.path(),
        &fixture.data,
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for(
        || !cards_json(&fixture.data).is_empty(),
        "the decision card",
    );
    kill_core(&mut core, fixture.dir.path());
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("press Ctrl-C to stop"),
        "the restarted core",
    );
    let cards = cards_json(&fixture.data);
    assert_eq!(cards.len(), 1, "the card is still open: {cards:?}");
    let card_id = cards[0]["id"].as_str().expect("card id").to_owned();
    answer(&fixture.data, &card_id, "red");
    wait_for(
        || cards_json(&fixture.data).is_empty(),
        "the answered card to resolve",
    );
    drop(core);
}

#[cfg(unix)]
#[test]
fn a_graceful_stop_and_restart_resumes_the_crewmate() {
    let fixture = CrashFixture::new();
    let assistant_turns = json!([create_spawn_turn(), immediate_turn(), immediate_turn()]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut core = start_core(
        fixture.dir.path(),
        &fixture.data,
        &assistant_turns,
        &crew_turns,
    );
    say(&fixture.data, &fixture.repo, "add hello.txt");
    wait_for(
        || {
            !tasks_json(&fixture.data).is_empty()
                && !received_prompts(&read_log_lines(&fixture.dir.path().join("crew.jsonl")))
                    .is_empty()
        },
        "the crewmate opening prompt to be delivered",
    );
    let status = std::process::Command::new("kill")
        .arg("-INT")
        .arg(core.child.id().to_string())
        .status()
        .expect("send SIGINT");
    assert!(status.success());
    let deadline = std::time::Instant::now() + support::DEADLINE;
    loop {
        if core.child.try_wait().expect("poll core").is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "core did not stop");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(core);

    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    wait_for(
        || core.stdout().contains("resumed crewmate"),
        "the resumed crewmate line",
    );
    let id = task_id(&fixture.data);
    let store_reader = reader(&fixture.data);
    let sessions = store_reader
        .sessions(id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    drop(store_reader);
    let events = events_json(&fixture.data, &id);
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::SessionResumed { .. })),
        "a SessionResumed event exists"
    );
    let crew_lines = read_log_lines(&fixture.dir.path().join("crew.jsonl"));
    let restart = crew_lines
        .iter()
        .rposition(|line| line["type"] == "start")
        .expect("a restarted crew agent");
    let methods: Vec<_> = crew_lines[restart..]
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str())
        .collect();
    assert!(
        methods.contains(&"session/load"),
        "the restarted crew agent loads its session: {methods:?}"
    );
    assert!(
        !methods.contains(&"session/new"),
        "no fresh crew session: {methods:?}"
    );
    drop(core);
}

fn use_the_earlier_branch_name(fixture: &CrashFixture, id: &str) {
    let earlier = format!("crewdeck/task/{id}");
    let local = format!("crewdeck/work/{id}/task");
    run_git(&fixture.repo, &["branch", "-m", &local, &earlier]);
    run_git(
        &fixture.repo,
        &[
            "symbolic-ref",
            &format!("refs/crewdeck/tasks/{id}"),
            &format!("refs/heads/{earlier}"),
        ],
    );
}

fn a_crash_while_a_task_branch_moves_loses_nothing(point: &str) {
    let fixture = CrashFixture::new();
    let mut core = drive_to_merge_card(&fixture, Some(point));
    let card = wait_for_merge_card(&fixture.data);
    let id = task_id(&fixture.data);
    use_the_earlier_branch_name(&fixture, &id);
    answer(&fixture.data, card["id"].as_str().expect("card id"), "land");
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let idle = json!([immediate_turn(), immediate_turn(), immediate_turn()]);
    let core = fixture.restart(
        &fixture.assistant_script(&idle),
        &fixture.crew_script(&idle),
    );
    wait_task_done(&fixture);

    assert_eq!(task_commit_count(&fixture.repo), 1, "{point}");
    assert_eq!(local_merged_events(&fixture.data, &id), 1, "{point}");
    let left = git_output(&fixture.repo, &["for-each-ref", "refs/heads/crewdeck"]);
    assert_eq!(left, "", "{point}");
    drop(core);
}

#[test]
fn a_crash_after_the_task_branch_was_copied_loses_nothing() {
    a_crash_while_a_task_branch_moves_loses_nothing("git.carry.after-branch");
}

#[test]
fn a_crash_after_the_task_folder_changed_its_branch_loses_nothing() {
    a_crash_while_a_task_branch_moves_loses_nothing("git.carry.after-head");
}

#[test]
fn a_crash_after_the_earlier_task_branch_was_deleted_loses_nothing() {
    a_crash_while_a_task_branch_moves_loses_nothing("git.carry.after-delete");
}

#[test]
fn a_crash_after_the_task_marker_moved_loses_nothing() {
    a_crash_while_a_task_branch_moves_loses_nothing("git.carry.after-marker");
}

fn finish_with_pull_requests(fixture: &CrashFixture) {
    let repo = fixture.repo.to_string_lossy().into_owned();
    let output = run_cli(
        &fixture.data,
        &["finish-mode", "pull-request", "--project", &repo],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn start_pull_request_task(point: &str) -> (CrashFixture, support::CoreRun) {
    let fixture = CrashFixture::with_pull_requests();
    let core = fixture.start_crashing(
        point,
        &json!([
            create_spawn_turn(),
            settle_done_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([crew_commit_turn(), immediate_turn()]),
    );
    finish_with_pull_requests(&fixture);
    say(&fixture.data, &fixture.repo, "add hello.txt");
    (fixture, core)
}

fn wait_task_done(fixture: &CrashFixture) {
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to finish after the restart",
    );
}

fn open_card(fixture: &CrashFixture) -> Option<Value> {
    cards_json(&fixture.data).into_iter().find(|card| {
        card["shape"]["kind"] == "decision"
            && card["shape"]["answer"].is_null()
            && card["shape"]["expiredAtMs"].is_null()
    })
}

fn a_crash_while_opening_leaves_one_pull_request(point: &str) {
    let (fixture, mut core) = start_pull_request_task(point);
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let id = task_id(&fixture.data);
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            settle_done_turn_for(&id),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn(), immediate_turn()])),
    );
    let card = wait_for_merge_card(&fixture.data);
    assert_eq!(fixture.gh().commands("create"), 1, "{point}");
    assert_eq!(fixture.gh().commands("merge"), 0, "{point}");

    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "merge",
    );
    wait_task_done(&fixture);
    assert_eq!(fixture.gh().commands("merge"), 1, "{point}");
    drop(core);
}

fn crash_while_merging(point: &str) -> (CrashFixture, support::CoreRun) {
    let (fixture, mut core) = start_pull_request_task(point);
    let card = wait_for_merge_card(&fixture.data);
    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "merge",
    );
    fixture.wait_crash_and_kill(&mut core);
    drop(core);
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    (fixture, core)
}

fn a_crash_while_merging_finishes_with_one_merge(point: &str) {
    let (fixture, core) = crash_while_merging(point);
    wait_task_done(&fixture);
    assert_eq!(fixture.gh().commands("merge"), 1, "{point}");
    assert_eq!(fixture.gh().state()["prs"][0]["state"], "MERGED");
    let id = task_id(&fixture.data);
    let merged = events_json(&fixture.data, &id)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::PullRequestMerged { .. }))
        .count();
    assert_eq!(merged, 1, "{point}");
    assert!(!fixture.data.join("worktrees").join(&id).exists());
    assert_eq!(task_commit_count(&fixture.repo), 0, "main is untouched");
    drop(core);
}

#[test]
fn pull_request_crash_after_the_push_opens_one_pull_request() {
    a_crash_while_opening_leaves_one_pull_request("forge.open.after-push");
}

#[test]
fn pull_request_crash_after_the_creation_finds_the_same_pull_request() {
    a_crash_while_opening_leaves_one_pull_request("forge.open.after-create");
}

#[test]
fn pull_request_crash_after_the_card_leaves_one_answerable_card() {
    a_crash_while_opening_leaves_one_pull_request("assistant.settle.after-card");
}

#[test]
fn pull_request_crash_before_acting_on_the_press_merges_once() {
    a_crash_while_merging_finishes_with_one_merge("assistant.answer.before-act");
}

#[test]
fn pull_request_crash_after_the_merge_was_sent_does_not_send_it_again() {
    a_crash_while_merging_finishes_with_one_merge("forge.merge.after-send");
}

#[test]
fn pull_request_crash_after_recording_the_merge_does_not_send_it_again() {
    a_crash_while_merging_finishes_with_one_merge("forge.merge.after-record");
}

#[test]
fn pull_request_crash_after_the_cleanup_still_finishes_the_task() {
    a_crash_while_merging_finishes_with_one_merge("assistant.pull-request.after-cleanup");
}

async fn crash_while_merging_together(
    point: &str,
    refused: &[u64],
) -> (CrashFixture, Vec<(String, String)>) {
    let fixture = CrashFixture::with_pull_requests();
    fixture.gh().set("squashesOnRemote", Value::from(true));
    fixture.gh().set("refusedMerges", json!(refused));
    let finished = two_finished_tasks(&fixture).await;
    let settles = finished
        .iter()
        .map(|(id, _)| settle_done_turn_for(id)["steps"][0].clone())
        .collect::<Vec<_>>();
    let settle_both = json!({
        "steps": settles,
        "response": {"stopReason":"end_turn","usage":null}
    });
    let mut core = fixture.start_crashing(
        point,
        &json!([settle_both, immediate_turn(), immediate_turn()]),
        &json!([immediate_turn()]),
    );
    finish_with_pull_requests(&fixture);
    say(&fixture.data, &fixture.repo, "settle them");
    let shared = || {
        cards_json(&fixture.data)
            .into_iter()
            .find(|card| card["together"].is_array())
    };
    wait_for(|| shared().is_some(), "the shared card");
    let card = shared().expect("shared card");
    assert_eq!(card["title"], "Merge these 2 pull requests?");
    answer(&fixture.data, card["id"].as_str().expect("id"), "merge");
    fixture.wait_crash_and_kill(&mut core);
    (fixture, finished)
}

fn restart_with(fixture: &CrashFixture, turns: &Value) -> support::CoreRun {
    fixture.restart(
        &fixture.assistant_script(turns),
        &fixture.crew_script(&json!([immediate_turn()])),
    )
}

fn push_foreign_work(fixture: &CrashFixture) {
    let dir = fixture.dir.path();
    run_git(dir, &["clone", "-q", "-b", "main", "origin.git", "other"]);
    let other = dir.join("other");
    std::fs::write(other.join("foreign.txt"), "foreign\n").expect("write");
    run_git(&other, &["add", "-A"]);
    run_git(
        &other,
        &[
            "-c",
            "user.name=other",
            "-c",
            "user.email=other@example.invalid",
            "commit",
            "-q",
            "-m",
            "foreign work",
        ],
    );
    run_git(&other, &["push", "-q", "origin", "main"]);
}

fn stopped_note_body(fixture: &CrashFixture) -> String {
    let note = || {
        cards_json(&fixture.data)
            .into_iter()
            .find(|card| card["title"] == "0 of 2 pull requests merged")
    };
    wait_for(|| note().is_some(), "the note about the stopped merges");
    note().expect("note")["bodyHtml"].to_string()
}

fn offers_its_own_merge(fixture: &CrashFixture, task: &str) -> bool {
    cards_json(&fixture.data).iter().any(|card| {
        card["taskId"] == task
            && !card["together"].is_array()
            && card["shape"]["kind"] == "decision"
            && card["shape"]["answer"].is_null()
            && card["shape"]["expiredAtMs"].is_null()
            && card["shape"]["options"]
                .as_array()
                .is_some_and(|options| options.iter().any(|option| option["id"] == "merge"))
    })
}

fn a_stop_after_the_restart_waits_for_a_new_press(
    fixture: &CrashFixture,
    finished: &[(String, String)],
    reason: &str,
) {
    let sent = fixture.gh().commands("merge");
    let (first, _) = &finished[0];
    let settle = settle_done_turn_for(first);
    let core = restart_with(
        fixture,
        &json!([immediate_turn(), settle, settle, immediate_turn()]),
    );
    let body = stopped_note_body(fixture);
    assert!(body.contains(reason), "{body}");
    wait_for(
        || {
            finished
                .iter()
                .all(|(id, _)| offers_its_own_merge(fixture, id))
        },
        "an open card of its own for every task",
    );
    say(&fixture.data, &fixture.repo, "settle the first one again");
    wait_for(
        || {
            let lines = read_log_lines(&fixture.dir.path().join("assistant.jsonl"));
            !post_restart_mcp_results(&lines, "settle_task").is_empty()
        },
        "the result of the later settle",
    );
    assert_eq!(fixture.gh().commands("merge"), sent);
    for (id, _) in finished {
        assert!(offers_its_own_merge(fixture, id));
    }
    assert!(
        tasks_json(&fixture.data)
            .iter()
            .all(|task| task["state"] != "done")
    );
    drop(core);
}

async fn a_crash_while_merging_together_merges_each_once(point: &str) {
    let (fixture, finished) = crash_while_merging_together(point, &[]).await;
    let core = restart_with(
        &fixture,
        &json!([immediate_turn(), immediate_turn(), immediate_turn()]),
    );
    wait_for(
        || {
            tasks_json(&fixture.data)
                .iter()
                .all(|task| task["state"] == "done")
        },
        "both tasks to finish after the restart",
    );
    assert_eq!(fixture.gh().commands("merge"), 2, "{point}");
    let origin = fixture.dir.path().join("origin.git");
    let files = git_output(&origin, &["ls-tree", "--name-only", "refs/heads/main"]);
    for name in ["one.txt", "two.txt"] {
        assert!(files.lines().any(|line| line == name), "{point}: {files}");
    }
    for (id, _) in &finished {
        let merged = events_json(&fixture.data, id)
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::PullRequestMerged { .. }))
            .count();
        assert_eq!(merged, 1, "{point}");
        assert!(!fixture.data.join("worktrees").join(id).exists());
    }
    drop(core);
}

#[tokio::test]
async fn shared_merge_crash_before_acting_on_the_press_merges_each_once() {
    a_crash_while_merging_together_merges_each_once("assistant.answer.before-act").await;
}

#[tokio::test]
async fn shared_merge_crash_after_the_first_merge_was_sent_merges_each_once() {
    a_crash_while_merging_together_merges_each_once("forge.merge.after-send").await;
}

#[tokio::test]
async fn shared_merge_crash_after_recording_the_first_merge_merges_each_once() {
    a_crash_while_merging_together_merges_each_once("forge.merge.after-record").await;
}

#[tokio::test]
async fn shared_merge_crash_after_the_first_cleanup_merges_each_once() {
    a_crash_while_merging_together_merges_each_once("assistant.pull-request.after-cleanup").await;
}

#[tokio::test]
async fn shared_merge_crash_between_the_intent_and_the_send_stops_and_sends_nothing() {
    let (fixture, _) = crash_while_merging_together("forge.merge.after-intent", &[]).await;
    let core = restart_with(
        &fixture,
        &json!([immediate_turn(), immediate_turn(), immediate_turn()]),
    );
    let body = stopped_note_body(&fixture);
    assert!(body.contains("will not send the merge again"), "{body}");
    assert_eq!(fixture.gh().commands("merge"), 0);
    assert!(
        tasks_json(&fixture.data)
            .iter()
            .all(|task| task["state"] != "done")
    );
    drop(core);
}

#[tokio::test]
async fn shared_merge_crash_before_the_first_send_merges_each_once() {
    a_crash_while_merging_together_merges_each_once("assistant.batch.after-answer").await;
}

#[tokio::test]
async fn shared_merge_stopped_after_a_crash_before_the_first_send_takes_the_answer_back() {
    let (fixture, finished) =
        crash_while_merging_together("assistant.batch.after-answer", &[]).await;
    push_foreign_work(&fixture);
    a_stop_after_the_restart_waits_for_a_new_press(
        &fixture,
        &finished,
        "moved after the card was shown",
    );
    let origin = fixture.dir.path().join("origin.git");
    assert_eq!(
        git_output(&origin, &["log", "-1", "--format=%s", "main"]),
        "foreign work"
    );
}

#[tokio::test]
async fn shared_merge_crash_while_taking_the_answer_back_names_only_the_task_to_blame() {
    let (fixture, _) = crash_while_merging_together("assistant.batch.after-answer", &[]).await;
    let mut prs = fixture.gh().state()["prs"].clone();
    prs[1]["isDraft"] = Value::from(true);
    fixture.gh().set("prs", prs);
    std::fs::remove_file(&fixture.marker).expect("remove the marker");
    let mut core = fixture.restart_crashing(
        "forge.merge.after-refusal",
        &fixture.assistant_script(&json!([immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    fixture.wait_crash_and_kill(&mut core);
    drop(core);

    let core = restart_with(&fixture, &json!([immediate_turn(), immediate_turn()]));
    let body = stopped_note_body(&fixture);
    assert!(
        body.contains("<p>DE-2: ") && body.contains("draft"),
        "{body}"
    );
    assert!(!body.contains("DE-1"), "{body}");
    assert_eq!(fixture.gh().commands("merge"), 0);
    drop(core);
}

#[tokio::test]
async fn shared_merge_crash_after_a_refusal_shows_the_card_of_the_refused_task_again() {
    let (fixture, finished) = crash_while_merging_together("forge.merge.after-refusal", &[1]).await;
    a_stop_after_the_restart_waits_for_a_new_press(&fixture, &finished, "GitHub refused the merge");
}

fn kill_while_gh_is_merging(mode: &str, reached: &str) -> (CrashFixture, support::CoreRun) {
    let (fixture, mut core) = start_pull_request_task("no.crash.point");
    let card = wait_for_merge_card(&fixture.data);
    fixture.gh().set("mergeMode", Value::from(mode));
    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "merge",
    );
    wait_for(
        || {
            fixture.gh().commands("merge") == 1
                && fixture.gh().state()["prs"][0]["state"] == reached
        },
        "gh to be working on the merge",
    );
    kill_core(&mut core, fixture.dir.path());
    drop(core);
    fixture.gh().set("mergeMode", Value::from("merges"));
    let core = fixture.restart(
        &fixture.assistant_script(&json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    (fixture, core)
}

#[test]
fn pull_request_kill_while_gh_works_finishes_a_merge_that_reached_github() {
    let (fixture, core) = kill_while_gh_is_merging("mergesThenHangs", "MERGED");
    wait_task_done(&fixture);
    assert_eq!(fixture.gh().commands("merge"), 1);
    drop(core);
}

#[test]
fn pull_request_kill_while_gh_works_never_sends_an_open_merge_again() {
    let (fixture, core) = kill_while_gh_is_merging("hangsWithoutMerging", "OPEN");
    wait_for(
        || open_card(&fixture).is_some(),
        "a card that explains the unclear merge",
    );
    let card = open_card(&fixture).expect("open card");
    assert_eq!(card["shape"]["options"][0]["id"], "check-again", "{card}");
    fixture.gh().set_pr("state", Value::from("MERGED"));
    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "check-again",
    );
    wait_task_done(&fixture);
    assert_eq!(fixture.gh().commands("merge"), 1);
    drop(core);
}

#[test]
fn pull_request_crash_between_the_intent_and_the_send_never_sends_by_itself() {
    let (fixture, core) = crash_while_merging("forge.merge.after-intent");
    wait_for(
        || open_card(&fixture).is_some(),
        "a card that explains the unclear merge",
    );
    let card = open_card(&fixture).expect("open card");
    assert_eq!(card["shape"]["options"][0]["id"], "check-again", "{card}");
    let body = card["bodyHtml"].as_str().expect("card body");
    assert!(body.contains("will not send the merge again"), "{body}");
    assert!(
        body.contains("https://github.com/acme/demo/pull/1"),
        "{body}"
    );
    assert_eq!(fixture.gh().commands("merge"), 0);
    assert_ne!(tasks_json(&fixture.data)[0]["state"], "done");
    drop(core);
}

#[tokio::test]
async fn a_discarded_task_starts_again_across_crashes_and_lands_on_the_original_branch() {
    let fixture = CrashFixture::new();
    let core = drive_to_merge_card(&fixture, None);
    let card = wait_for_merge_card(&fixture.data);
    let old = task_id(&fixture.data);
    std::fs::write(
        fixture.data.join("worktrees").join(&old).join("notes.txt"),
        "unfinished\n",
    )
    .expect("unfinished edit");
    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "discard",
    );
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the discard to finish",
    );
    let receipt = wait_for_merge_card(&fixture.data);
    assert_eq!(receipt["purpose"], "note", "{receipt:?}");
    answer(
        &fixture.data,
        receipt["id"].as_str().expect("card id"),
        "ack",
    );
    drop(core);
    let main = git_output(&fixture.repo, &["rev-parse", "main"]);
    let kept_ref = format!("refs/crewdeck/kept/{old}");
    let kept = git_output(&fixture.repo, &["rev-parse", &kept_ref]);
    let old_events = events_json(&fixture.data, &old);

    let store = std::sync::Arc::new(
        crewdeck_store::Store::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("store"),
    );
    let (started, _) =
        crewdeck_core::start_task_again(&store, &fixture.data, old.parse().expect("task id"))
            .await
            .expect("start again");
    assert!(started.created);
    drop(store);
    let new = started.task.id.to_string();

    let assistant = json!([
        {
            "steps":[{"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":new,
                "prompt":"finish the notes"
            }}],
            "response":{"stopReason":"end_turn","usage":null}
        },
        settle_done_turn_for(&new),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew = json!([
        {
            "steps":[
                {"type":"writeFile","path":"more.txt","contents":"more\n"},
                {"type":"run","program":"git","args":["add","more.txt"]},
                {"type":"run","program":"git","args":[
                    "-c","user.name=crewdeck-test",
                    "-c","user.email=test@example.invalid",
                    "commit","-m","Finish the notes"
                ]}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        },
        immediate_turn()
    ]);
    std::fs::remove_file(fixture.dir.path().join("crew.jsonl")).expect("old crew log");
    let mut core = fixture.restart_crashing(
        "git.worktree.before-marker",
        &fixture.assistant_script(&assistant),
        &script_json("crew-session-again", &crew),
    );
    fixture.wait_crash_and_kill(&mut core);
    drop(core);
    let core = fixture.restart(
        &fixture.assistant_script(&assistant),
        &script_json("crew-session-again", &crew),
    );

    let card = wait_for_merge_card(&fixture.data);
    assert_eq!(card["taskId"], new, "{card:?}");
    assert_eq!(tasks_json(&fixture.data).len(), 2);
    let prompts = received_prompts(&read_log_lines(&fixture.dir.path().join("crew.jsonl")));
    assert!(prompts[0].contains("## Saved work"), "{}", prompts[0]);
    assert!(
        prompts[0].contains("Nobody reviewed them"),
        "{}",
        prompts[0]
    );
    assert_eq!(git_output(&fixture.repo, &["rev-parse", "main"]), main);
    answer(&fixture.data, card["id"].as_str().expect("card id"), "land");
    wait_for(
        || local_merged_events(&fixture.data, &new) == 1,
        "the new task to land",
    );
    assert_eq!(
        git_output(&fixture.repo, &["show", "main:notes.txt"]),
        "unfinished"
    );
    assert_eq!(
        git_output(&fixture.repo, &["show", "main:more.txt"]),
        "more"
    );
    assert_eq!(
        git_output(&fixture.repo, &["show", "main:hello.txt"]),
        "hello"
    );
    assert_eq!(git_output(&fixture.repo, &["rev-parse", &kept_ref]), kept);
    assert_eq!(events_json(&fixture.data, &old), old_events);
    drop(core);
}

#[tokio::test]
async fn a_crash_while_a_discard_removes_files_saves_the_whole_work() {
    let fixture = CrashFixture::new();
    let mut core = drive_to_merge_card(&fixture, Some("git.discard.before-remove"));
    let card = wait_for_merge_card(&fixture.data);
    let old = task_id(&fixture.data);
    let worktree = fixture.data.join("worktrees").join(&old);
    std::fs::write(worktree.join("notes.txt"), "unfinished\n").expect("unfinished edit");
    answer(
        &fixture.data,
        card["id"].as_str().expect("card id"),
        "discard",
    );
    fixture.wait_crash_and_kill(&mut core);
    drop(core);
    std::fs::remove_file(worktree.join("notes.txt")).expect("remove the untracked file");
    std::fs::remove_file(worktree.join("hello.txt")).expect("remove the committed file");

    let core = fixture.restart(
        &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
        &fixture.crew_script(&json!([immediate_turn()])),
    );
    wait_for(
        || {
            tasks_json(&fixture.data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the discard to finish after the restart",
    );
    drop(core);
    assert!(!worktree.exists());

    let store = std::sync::Arc::new(
        crewdeck_store::Store::open(fixture.data.join(crewdeck_core::DB_FILE)).expect("store"),
    );
    let (started, _) =
        crewdeck_core::start_task_again(&store, &fixture.data, old.parse().expect("task id"))
            .await
            .expect("start again");
    drop(store);
    let start = events_json(&fixture.data, &started.task.id.to_string())
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::StartedAgain { saved } => Some(saved.start),
            _ => None,
        })
        .expect("saved start");
    for (name, content) in [("notes.txt", "unfinished"), ("hello.txt", "hello")] {
        assert_eq!(
            git_output(&fixture.repo, &["show", &format!("{start}:{name}")]),
            content
        );
    }
}

#[cfg(unix)]
fn waiting_git(fixture: &CrashFixture) -> (std::path::PathBuf, std::path::PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::var_os("PATH").expect("search path");
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .expect("git");
    let wait = fixture.dir.path().join("wait");
    let started = fixture.dir.path().join("started");
    let tools = fixture.dir.path().join("tools");
    std::fs::create_dir(&tools).expect("tools folder");
    let script = format!(
        "#!/bin/sh\ncase \"$GIT_COMMON_DIR\" in\n*git-settings*) if [ -e '{0}' ]; then echo $$ > '{1}'; while [ -e '{0}' ]; do sleep 0.05; done; fi ;;\nesac\nexec '{2}' \"$@\"\n",
        wait.display(),
        started.display(),
        real.display()
    );
    let git = tools.join("git");
    std::fs::write(&git, script).expect("git");
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let path = std::iter::once(tools).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).expect("search path");
    (wait, started, path.to_string_lossy().into_owned())
}

#[cfg(unix)]
#[test]
fn a_git_call_that_a_crash_or_a_quit_ends_leaves_no_copy_of_git_settings() {
    for is_crash in [true, false] {
        let fixture = CrashFixture::new();
        let (wait, started, path) = waiting_git(&fixture);
        let copies = || {
            let folder = fixture.data.join("git-settings");
            std::fs::read_dir(folder).map_or(0, Iterator::count)
        };
        for (name, turns) in [
            (
                "assistant",
                json!([
                    create_spawn_turn(),
                    settle_done_turn(),
                    immediate_turn(),
                    immediate_turn()
                ]),
            ),
            ("crew", json!([crew_commit_turn(), immediate_turn()])),
        ] {
            write_script_value(
                &fixture.dir.path().join(format!("{name}-script.json")),
                &script_json(&format!("{name}-session"), &turns),
            );
        }
        let mut core = start_core_with(fixture.dir.path(), &fixture.data, &[("PATH", &path)]);
        quick_care(&fixture.data, &fixture.repo);
        say(&fixture.data, &fixture.repo, "add hello.txt");
        let card = wait_for_merge_card(&fixture.data);
        std::fs::write(&wait, "").expect("wait");
        answer(
            &fixture.data,
            card["id"].as_str().expect("card id"),
            "discard",
        );
        wait_for(
            || std::fs::read_to_string(&started).is_ok_and(|pid| pid.ends_with('\n')),
            "a Git call in the task folder",
        );
        assert_eq!(copies(), 1);
        let git_call = std::fs::read_to_string(&started).expect("process id");
        let git_call = git_call.trim();
        if is_crash {
            kill_core(&mut core, fixture.dir.path());
            assert_eq!(copies(), 1);
            let ended = std::process::Command::new("kill")
                .args(["-9", git_call])
                .status();
            assert!(ended.expect("end the Git call").success());
            std::fs::remove_file(&wait).expect("go on");
        } else {
            let asked = std::process::Command::new("kill")
                .args(["-INT", &core.child.id().to_string()])
                .status();
            assert!(asked.expect("send SIGINT").success());
            std::thread::sleep(std::time::Duration::from_millis(300));
            std::fs::remove_file(&wait).expect("go on");
            wait_for(
                || !processes::process_running(u64::from(core.child.id())),
                "the core to stop",
            );
            assert_eq!(copies(), 0);
        }
        drop(core);

        let core = fixture.restart(
            &fixture.assistant_script(&json!([immediate_turn(), immediate_turn()])),
            &fixture.crew_script(&json!([immediate_turn()])),
        );
        wait_for(
            || {
                tasks_json(&fixture.data)
                    .first()
                    .is_some_and(|task| task["state"] == "done")
            },
            "the discard to finish after the restart",
        );
        assert_eq!(copies(), 0);
        drop(core);
    }
}

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod assistant_agent;
mod processes;
mod support;

use std::sync::Arc;

use crewdeck_acp::{
    AcpRuntime, AgentInfo, AgentProfile, AgentRuntime, AgentSession, CheckReport, CheckRequest,
    CloseOutcome, Launch, Prompt, StartRequest, Started, SteerMode, TurnOutcome,
};
use crewdeck_crew::{CrewRuntime, CrewRuntimes, ResumeOutcome};
use crewdeck_store::Store;
use crewdeck_types::{
    AgentKind, Card, InboxMessage, InboxRecipient, Keys, SessionRole, SessionState, SteerTask,
    SubmitText,
};
use serde_json::{Value, json};
use support::{
    fake_agent_path, git_output, immediate_turn, init_repo, mcp_results, read_log_lines,
    received_prompts, run_cli, start_core, start_core_with_crew_models, wait_for, write_script,
};
use tokio::sync::Notify;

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

fn tasks_json(data: &std::path::Path) -> Vec<Value> {
    let output = run_cli(data, &["tasks", "--json"]);
    assert!(
        output.status.success(),
        "tasks failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("tasks json")
}

fn cards_json(data: &std::path::Path) -> Vec<Value> {
    let output = run_cli(data, &["cards", "--json"]);
    assert!(
        output.status.success(),
        "cards failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cards json")
}

fn say(data: &std::path::Path, repo: &std::path::Path, text: &str) -> String {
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

fn answer(data: &std::path::Path, card_id: &str, choice: &str) {
    let output = run_cli(data, &["answer", card_id, choice]);
    assert!(
        output.status.success(),
        "answer failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
fn interrupt_core(core: &mut support::CoreRun) -> std::process::ExitStatus {
    let status = std::process::Command::new("kill")
        .arg("-INT")
        .arg(core.child.id().to_string())
        .status()
        .expect("send SIGINT");
    assert!(status.success());
    let deadline = std::time::Instant::now() + support::DEADLINE;
    loop {
        if let Some(status) = core.child.try_wait().expect("poll core") {
            return status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = core.child.kill();
            let _ = core.child.wait();
            panic!(
                "core did not stop within {:?} after SIGINT\nstdout:\n{}\nstderr:\n{}",
                support::DEADLINE,
                core.stdout(),
                core.stderr()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(not(unix))]
fn interrupt_core(core: &mut support::CoreRun) {
    core.child.kill().expect("kill core");
    core.child.wait().expect("wait for core");
}

#[test]
fn a_terminal_message_becomes_a_crewmate_commit_and_a_card_and_the_task_settles_after_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let mut core = start_core(dir.path(), &data, &assistant_turns, &crew_turns);
    let care = run_cli(
        &data,
        &["care", "quick", "--project", &repo.to_string_lossy()],
    );
    assert!(
        care.status.success(),
        "care failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&care.stdout),
        String::from_utf8_lossy(&care.stderr)
    );

    say(&data, &repo, "add hello.txt");
    wait_for(|| !cards_json(&data).is_empty(), "the decision card");
    let cards = cards_json(&data);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["title"], "Merge \"Add hello.txt\"?");
    assert_eq!(cards[0]["shape"]["kind"], "decision");
    let options = cards[0]["shape"]["options"].as_array().expect("options");
    let choices = options
        .iter()
        .map(|option| option["id"].as_str().expect("option id"))
        .collect::<Vec<_>>();
    assert_eq!(choices, vec!["land", "discard"]);
    let card_id = cards[0]["id"].as_str().expect("card id").to_owned();

    let tasks = tasks_json(&data);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["state"], "waiting", "{tasks:?}");
    let task_id = tasks[0]["id"].as_str().expect("task id").to_owned();
    let plain = run_cli(&data, &["tasks", "--project", &repo.to_string_lossy()]);
    assert!(plain.status.success());
    let plain_text = String::from_utf8_lossy(&plain.stdout);
    assert!(
        plain_text.contains(&format!("{task_id}  waiting  ")),
        "{plain_text}"
    );
    assert!(plain_text.contains("Add hello.txt"), "{plain_text}");
    let of_project = run_cli(
        &data,
        &["cards", "--json", "--project", &repo.to_string_lossy()],
    );
    assert!(of_project.status.success());
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&of_project.stdout).expect("project cards"),
        cards
    );
    let branch = format!("crewdeck/work/{task_id}/task");
    assert_eq!(
        git_output(&repo, &["log", "-1", "--format=%s", &branch]),
        "Add hello.txt"
    );
    assert_eq!(
        git_output(&repo, &["show", &format!("{branch}:hello.txt")]),
        "hello"
    );

    answer(&data, &card_id, "land");
    wait_for(
        || {
            tasks_json(&data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to settle",
    );
    assert!(repo.join("hello.txt").is_file());
    assert_eq!(
        std::fs::read_to_string(repo.join("hello.txt")).expect("landed hello.txt"),
        "hello\n"
    );
    let branch_tip = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .status()
        .expect("show-ref task branch");
    assert!(!branch_tip.success());
    let assistant_lines = read_log_lines(&dir.path().join("assistant.jsonl"));
    let prompts = received_prompts(&assistant_lines);
    assert!(!prompts.is_empty());
    assert!(
        !prompts
            .iter()
            .any(|prompt| prompt.contains("The user answered a decision card")),
        "prompts: {prompts:?}"
    );
    assert!(
        !prompts.iter().any(|prompt| prompt.contains(&card_id)),
        "prompts: {prompts:?}"
    );
    let open = cards_json(&data);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["shape"]["kind"], "note");
    assert_eq!(open[0]["title"], "Merged: Add hello.txt");
    let receipt_id = open[0]["id"].as_str().expect("receipt id").to_owned();

    answer(&data, &receipt_id, "ack");
    assert_eq!(cards_json(&data), Vec::<Value>::new());

    #[cfg(unix)]
    {
        let status = interrupt_core(&mut core);
        assert!(status.success(), "core exit status: {status}");
        assert!(
            core.stdout().contains("crewdeck core stopped"),
            "stdout:\n{}",
            core.stdout()
        );
        assert!(!data.join("cli-control.json").exists());
    }
    #[cfg(not(unix))]
    interrupt_core(&mut core);
}

#[cfg(target_os = "linux")]
#[test]
fn the_core_asks_the_system_to_stay_awake_while_a_crewmate_works() {
    use crewdeck_core::{AwakeSystem, Power, SystemAwake};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    init_repo(&repo);
    for (role, turns) in [
        ("assistant", json!([create_spawn_turn(), immediate_turn()])),
        (
            "crew",
            json!([{"steps":[{"type":"sleepMs","ms":2_000}],"response":{"stopReason":"end_turn"}}]),
        ),
    ] {
        write_script(
            &dir.path().join(format!("{role}-script.json")),
            &format!("{role}-session"),
            &["swe-2-1-medium"],
            &turns,
        );
    }
    let mut command = support::core_command(dir.path(), &data);
    command.env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent/bus");
    let core = support::start_command(dir.path(), command);
    support::wait_for_ready(&core);
    let refused = "the computer could not be kept awake";
    assert!(!core.stderr().contains(refused), "{}", core.stderr());

    say(&data, &repo, "add hello.txt");

    let crew_log = dir.path().join("crew.jsonl");
    wait_for(
        || !received_prompts(&read_log_lines(&crew_log)).is_empty(),
        "the crewmate to start",
    );
    if SystemAwake.power() == Power::External {
        wait_for(
            || core.stderr().contains(refused),
            "the request to stay awake",
        );
    }
}

#[test]
fn neither_the_assistant_nor_a_crewmate_can_act_as_the_user() {
    for agent in ["devin", "claude"] {
        agents_cannot_act_as_the_user(agent);
    }
}

fn agents_cannot_act_as_the_user(agent: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let press = json!({
        "type":"run",
        "program":env!("CARGO_BIN_EXE_crewdeck-cli"),
        "args":[
            "--data-dir", data.to_string_lossy(),
            "answer", "00000000-0000-0000-0000-000000000000", "allow",
        ],
    });
    let mut assistant_turn = create_spawn_turn();
    assistant_turn["steps"]
        .as_array_mut()
        .expect("steps")
        .insert(0, press.clone());
    let core = start_core(
        dir.path(),
        &data,
        &json!([assistant_turn, immediate_turn(), immediate_turn()]),
        &json!([{"steps":[press],"response":{"stopReason":"end_turn"}}]),
    );

    if agent != "devin" {
        let chosen = run_cli(&data, &["assistant-agent", agent]);
        assert!(chosen.status.success(), "{chosen:?}");
        wait_for(
            || {
                core.stdout()
                    .contains(&format!("the assistant now runs on {agent}"))
            },
            "the assistant to change",
        );
    }

    say(&data, &repo, "add a file");

    for log in ["assistant.jsonl", "crew.jsonl"] {
        let log = dir.path().join(log);
        let refused = || {
            read_log_lines(&log)
                .into_iter()
                .find(|line| line["type"] == "runResult")
        };
        wait_for(|| refused().is_some(), "the command to finish");
        let result = refused().expect("run result");
        assert_eq!(result["status"], 1, "{result}");
        let stderr = result["stderr"].as_str().expect("stderr");
        assert!(stderr.contains("acts as the user"), "{stderr}");
    }
}

#[test]
fn a_claude_project_builds_with_opus_and_lands() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_done_turn(),
        immediate_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let mut core = start_core_with_crew_models(
        dir.path(),
        &data,
        &assistant_turns,
        &crew_turns,
        &["default", "sonnet", "opus"],
    );
    let repo_arg = repo.to_string_lossy().into_owned();
    for args in [["care", "quick"], ["crew-agent", "claude"]] {
        let output = run_cli(&data, &[args[0], args[1], "--project", &repo_arg]);
        assert!(
            output.status.success(),
            "{args:?} failed\nstderr:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    say(&data, &repo, "add hello.txt");
    wait_for(|| !cards_json(&data).is_empty(), "the merge card");
    let cards = cards_json(&data);
    assert_eq!(cards[0]["title"], "Merge \"Add hello.txt\"?", "{cards:?}");
    let task_id = tasks_json(&data)[0]["id"]
        .as_str()
        .expect("task id")
        .to_owned();
    let worktree = data.join("worktrees").join(&task_id);
    answer(&data, cards[0]["id"].as_str().expect("card id"), "land");
    wait_for(
        || {
            tasks_json(&data)
                .first()
                .is_some_and(|task| task["state"] == "done")
        },
        "the task to settle",
    );
    assert!(!worktree.exists());
    assert_eq!(
        git_output(&repo, &["ls-tree", "--name-only", "main"]),
        "README.md\nhello.txt"
    );

    let crew_lines = read_log_lines(&dir.path().join("crew.jsonl"));
    let selected = crew_lines
        .iter()
        .filter(|line| line["message"]["method"] == "session/set_config_option")
        .map(|line| &line["message"]["params"])
        .filter(|params| params["configId"] == "model")
        .map(|params| params["value"].clone())
        .collect::<Vec<_>>();
    assert_eq!(selected, vec![json!("opus")]);

    interrupt_core(&mut core);
    drop(core);
    let store = Store::open(data.join(crewdeck_core::DB_FILE)).expect("open store");
    let reader = store.reader().expect("store reader");
    let sessions = reader
        .sessions(task_id.parse().expect("task id"))
        .expect("sessions");
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0].role, SessionRole::Builder);
    assert_eq!(sessions[0].agent, AgentKind::Claude);
    drop(reader);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(store.close());
}

#[test]
fn restarting_the_core_mid_turn_handles_the_message_once_without_a_duplicate_task() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let crashing_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"sleepMs","ms":60000,"once":true},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"create hello.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let assistant_turns = json!([crashing_turn, immediate_turn(), immediate_turn()]);
    let crew_turns = json!([immediate_turn(), immediate_turn()]);
    let mut first = start_core(dir.path(), &data, &assistant_turns, &crew_turns);

    let message_id = say(&data, &repo, "add hello.txt");
    wait_for(
        || {
            let lines = read_log_lines(&dir.path().join("assistant.jsonl"));
            mcp_results(&lines, "create_task").len() == 1
                && lines.iter().any(|line| line["type"] == "once")
        },
        "the assistant to enter the once sleep",
    );
    first.child.kill().expect("kill the first core");
    first.child.wait().expect("wait for the first core");
    drop(first);

    let mut second = start_core(dir.path(), &data, &assistant_turns, &crew_turns);
    let turn_ended = format!("assistant turn ended for message {message_id}");
    wait_for(
        || {
            let lines = read_log_lines(&dir.path().join("assistant.jsonl"));
            second.stdout().contains(&turn_ended)
                && mcp_results(&lines, "create_task").len() == 2
                && mcp_results(&lines, "spawn_crewmate").len() == 1
        },
        "the redelivered message to finish",
    );

    let assistant_lines = read_log_lines(&dir.path().join("assistant.jsonl"));
    let creations = mcp_results(&assistant_lines, "create_task");
    assert_eq!(creations.len(), 2, "{creations:?}");
    assert_eq!(creations[0]["result"]["structuredContent"]["created"], true);
    assert_eq!(
        creations[1]["result"]["structuredContent"]["created"],
        false
    );
    assert_eq!(mcp_results(&assistant_lines, "spawn_crewmate").len(), 1);
    let tasks = tasks_json(&data);
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    let task_id = tasks[0]["id"].as_str().expect("task id").to_owned();

    #[cfg(unix)]
    {
        let status = interrupt_core(&mut second);
        assert!(status.success(), "core exit status: {status}");
    }
    #[cfg(not(unix))]
    interrupt_core(&mut second);
    drop(second);

    let store = Store::open(data.join(crewdeck_core::DB_FILE)).expect("open store");
    let reader = store.reader().expect("store reader");
    let task_id = task_id.parse().expect("task id");
    assert_eq!(reader.sessions(task_id).expect("sessions").len(), 1);
    let cards = reader.cards(task_id).expect("cards");
    assert!(
        !cards.iter().any(|card| {
            card.title == "The assistant could not handle this"
                || card.title == "The assistant hit an error during this work"
        }),
        "cards: {cards:?}"
    );
    assert!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .expect("assistant inbox")
            .iter()
            .all(|message| message.id.to_string() != message_id)
    );
    drop(reader);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(store.close());
}

fn scripted_runtime(script: &std::path::Path, log: &std::path::Path) -> AcpRuntime {
    let mut profile = AgentProfile::devin();
    profile.steer = SteerMode::Queue;
    profile.launch = Launch::new(fake_agent_path());
    profile.launch.args = vec![
        "--script".to_owned(),
        script.to_string_lossy().into_owned(),
        "--log".to_owned(),
        log.to_string_lossy().into_owned(),
    ];
    AcpRuntime::new(profile)
}

#[derive(Clone)]
struct HeldSession {
    stopping: Arc<Notify>,
    let_stop: Arc<Notify>,
}

impl HeldSession {
    async fn stop(self) {
        self.stopping.notify_one();
        self.let_stop.notified().await;
    }
}

impl AgentSession for HeldSession {
    fn acp_session_id(&self) -> &'static str {
        "held-session"
    }

    fn accepts_pictures(&self) -> bool {
        false
    }

    async fn prompt(&self, _prompt: impl Into<Prompt> + Send) -> crewdeck_acp::Result<TurnOutcome> {
        std::future::pending().await
    }

    async fn steer(&self, prompt: impl Into<Prompt> + Send) -> crewdeck_acp::Result<TurnOutcome> {
        self.prompt(prompt).await
    }

    async fn cancel(&self) -> crewdeck_acp::Result<()> {
        Ok(())
    }

    async fn wait_closed(&self) {
        std::future::pending().await
    }

    fn is_closed(&self) -> bool {
        false
    }

    async fn detach(self) -> crewdeck_acp::Result<()> {
        self.stop().await;
        Ok(())
    }

    async fn close(self) -> crewdeck_acp::Result<CloseOutcome> {
        self.stop().await;
        Ok(CloseOutcome::NotSent)
    }
}

struct HeldAssistant {
    profile: AgentProfile,
    starting: Arc<Notify>,
    session: Option<HeldSession>,
}

impl HeldAssistant {
    fn new(session: Option<HeldSession>) -> Self {
        Self {
            profile: AgentProfile::devin(),
            starting: Arc::new(Notify::new()),
            session,
        }
    }
}

impl AgentRuntime for HeldAssistant {
    type Session = HeldSession;

    fn profile(&self) -> &AgentProfile {
        &self.profile
    }

    async fn new_session(&self, _req: StartRequest) -> crewdeck_acp::Result<Started<HeldSession>> {
        self.starting.notify_one();
        let Some(session) = self.session.clone() else {
            return std::future::pending().await;
        };
        let (_, events) = tokio::sync::mpsc::unbounded_channel();
        Ok(Started {
            session,
            events,
            agent: AgentInfo {
                name: "held".to_owned(),
                title: None,
                version: "1.0".to_owned(),
                auth_methods: Vec::new(),
            },
            model: None,
        })
    }

    async fn load_session(
        &self,
        req: StartRequest,
        _acp_session_id: String,
    ) -> crewdeck_acp::Result<Started<HeldSession>> {
        self.new_session(req).await
    }

    async fn check(&self, _req: CheckRequest) -> crewdeck_acp::Result<CheckReport> {
        Err(crewdeck_acp::Error::Closed)
    }
}

struct WaitingCrewmate {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    session: crewdeck_types::AgentSession,
}

impl WaitingCrewmate {
    async fn after_a_normal_quit() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&data).expect("data dir");
        init_repo(&repo);
        let assistant_script = dir.path().join("assistant-script.json");
        write_script(
            &assistant_script,
            "assistant-session",
            &[],
            &json!([create_spawn_turn(), immediate_turn(), immediate_turn()]),
        );
        write_script(
            &dir.path().join("crew-script.json"),
            "crew-session",
            &["swe-2"],
            &json!([{
                "steps":[{
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "title":"touch gate.txt",
                        "kind":"execute",
                        "rawInput":{"command":"touch gate.txt"}
                    },
                    "options":[
                        {"optionId":"allow_once","name":"allow_once","kind":"allow_once"},
                        {"optionId":"reject_once","name":"reject_once","kind":"reject_once"}
                    ]
                }],
                "response":{"stopReason":"end_turn","usage":null}
            }, immediate_turn()]),
        );
        let store = Arc::new(Store::open(data.join("crewdeck.db")).expect("store"));
        let project = crewdeck_core::ensure_project(&store, &repo)
            .await
            .expect("project");
        let seat = crewdeck_core::start_assistant(
            Arc::clone(&store),
            &data,
            scripted_runtime(&assistant_script, &dir.path().join("assistant.jsonl")),
            crew_runtimes(dir.path()),
        )
        .await;
        assert_eq!(seat.down_reason(), None);
        crewdeck_core::submit_text(
            &store,
            SubmitText {
                project_id: project.id,
                text: "add hello.txt".to_owned(),
                attachments: Vec::new(),
            },
        )
        .await
        .expect("submit");
        let card = waiting_card(&store);
        let session = store
            .reader()
            .expect("reader")
            .open_sessions()
            .expect("open sessions")
            .remove(0);
        seat.shutdown().await;
        let crewmate = Self {
            dir,
            store,
            session,
        };
        assert_eq!(crewmate.open_card(), None, "{card:?}");
        assert_eq!(crewmate.pending()[0].delivery_attempts, 1);
        crewmate
    }

    fn data(&self) -> std::path::PathBuf {
        self.dir.path().join("data")
    }

    fn open_card(&self) -> Option<Card> {
        first_open_card(&self.store)
    }

    fn pending(&self) -> Vec<InboxMessage> {
        self.store
            .reader()
            .expect("reader")
            .unacknowledged_inbox_messages(&InboxRecipient::CrewSession {
                session_id: self.session.id,
            })
            .expect("crew inbox")
    }

    fn state(&self) -> SessionState {
        self.store
            .reader()
            .expect("reader")
            .session(self.session.id)
            .expect("session read")
            .expect("session row")
            .state
    }

    fn prompts(&self) -> usize {
        received_prompts(&read_log_lines(&self.dir.path().join("crew.jsonl"))).len()
    }
}

fn crew_runtimes(dir: &std::path::Path) -> CrewRuntimes<AcpRuntime> {
    CrewRuntimes::new([CrewRuntime {
        runtime: scripted_runtime(&dir.join("crew-script.json"), &dir.join("crew.jsonl")),
        builder_model: Some("swe-2".to_owned()),
    }])
}

fn first_open_card(store: &Store) -> Option<Card> {
    store
        .reader()
        .expect("reader")
        .open_cards()
        .expect("open cards")
        .into_iter()
        .next()
}

fn waiting_card(store: &Store) -> Card {
    wait_for(
        || first_open_card(store).is_some(),
        "the crewmate's permission card",
    );
    first_open_card(store).expect("the permission card")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_crew_message_is_not_delivered_while_the_assistant_is_stopping() {
    let crewmate = WaitingCrewmate::after_a_normal_quit().await;
    let held = HeldSession {
        stopping: Arc::new(Notify::new()),
        let_stop: Arc::new(Notify::new()),
    };
    let seat = crewdeck_core::start_assistant(
        Arc::clone(&crewmate.store),
        &crewmate.data(),
        HeldAssistant::new(Some(held.clone())),
        crew_runtimes(crewmate.dir.path()),
    )
    .await;
    assert_eq!(seat.down_reason(), None);
    let card = waiting_card(&crewmate.store);
    let prompts = crewmate.prompts();
    let queued = crewdeck_core::steer_task(
        &crewmate.store,
        SteerTask {
            task_id: crewmate.session.task_id,
            text: "second message".to_owned(),
        },
    )
    .await
    .expect("steer");

    let shutdown = tokio::spawn(seat.shutdown());
    tokio::time::timeout(support::DEADLINE, held.stopping.notified())
        .await
        .expect("the assistant is stopping");
    crewmate
        .store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .expect("answer");
    wait_for(
        || {
            crewmate
                .pending()
                .iter()
                .all(|message| message.id == queued.id)
        },
        "the running turn to end",
    );
    assert!(!shutdown.is_finished());
    held.let_stop.notify_one();
    shutdown.await.expect("shutdown");

    let pending = crewmate.pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, queued.id);
    assert_eq!(pending[0].delivery_attempts, 0);
    assert_eq!(crewmate.prompts(), prompts);
    crewmate.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_while_the_assistant_is_starting_never_uses_up_a_crewmate() {
    let crewmate = WaitingCrewmate::after_a_normal_quit().await;
    let prompts = crewmate.prompts();

    for quit in 1..=4 {
        let assistant = HeldAssistant::new(None);
        let starting = Arc::clone(&assistant.starting);
        let (quit_tx, quit_rx) = tokio::sync::oneshot::channel::<()>();
        let store = Arc::clone(&crewmate.store);
        let data = crewmate.data();
        let crew = crew_runtimes(crewmate.dir.path());
        let startup = tokio::spawn(async move {
            crewdeck_core::start_assistant_unless_quit(
                store,
                &data,
                assistant,
                crew,
                Keys::default(),
                async {
                    let _ = quit_rx.await;
                },
            )
            .await
            .is_none()
        });
        tokio::time::timeout(support::DEADLINE, starting.notified())
            .await
            .expect("the assistant is starting");
        waiting_card(&crewmate.store);
        assert_eq!(crewmate.pending()[0].delivery_attempts, 2, "quit {quit}");

        quit_tx.send(()).expect("quit");
        let stopped_early = tokio::time::timeout(support::DEADLINE, startup)
            .await
            .expect("the quit does not wait for the assistant to start")
            .expect("startup task");

        assert!(stopped_early, "quit {quit}");
        assert_eq!(crewmate.pending()[0].delivery_attempts, 1, "quit {quit}");
        assert_eq!(crewmate.state(), SessionState::Active, "quit {quit}");
        assert_eq!(crewmate.open_card(), None, "quit {quit}");
        assert_eq!(crewmate.prompts(), prompts + quit, "quit {quit}");
    }

    let held = HeldSession {
        stopping: Arc::new(Notify::new()),
        let_stop: Arc::new(Notify::new()),
    };
    held.let_stop.notify_one();
    let seat = crewdeck_core::start_assistant(
        Arc::clone(&crewmate.store),
        &crewmate.data(),
        HeldAssistant::new(Some(held)),
        crew_runtimes(crewmate.dir.path()),
    )
    .await;
    assert!(
        matches!(
            seat.recovered(),
            [(id, _, ResumeOutcome::Resumed(_))] if *id == crewmate.session.id
        ),
        "{:?}",
        seat.recovered()
    );
    let card = waiting_card(&crewmate.store);
    crewmate
        .store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .expect("answer");
    wait_for(|| crewmate.pending().is_empty(), "the crewmate to finish");
    seat.shutdown().await;
    crewmate.store.close().await;
}

fn hang_at_startup(script: &std::path::Path) {
    let mut hanging: Value =
        serde_json::from_str(&std::fs::read_to_string(script).expect("read script"))
            .expect("script json");
    hanging["initialize"]["sleepMs"] = json!(600_000);
    std::fs::write(script, hanging.to_string()).expect("write script");
}

fn assert_agents_end(dir: &std::path::Path) {
    for log in ["assistant.jsonl", "crew.jsonl"] {
        for pid in processes::agent_pids(&dir.join(log)) {
            wait_for(
                || !processes::process_running(pid),
                &format!("agent {pid} in {log} to end"),
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_while_a_down_assistant_is_started_again_does_not_wait_for_it() {
    let crewmate = WaitingCrewmate::after_a_normal_quit().await;
    let dir = crewmate.dir.path();
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.join("no-such-agent"));
    let seat = crewdeck_core::start_assistant(
        Arc::clone(&crewmate.store),
        &crewmate.data(),
        AcpRuntime::new(missing),
        crew_runtimes(dir),
    )
    .await;
    assert!(seat.is_down());
    waiting_card(&crewmate.store);
    let prompts = crewmate.prompts();
    let queued = crewdeck_core::steer_task(
        &crewmate.store,
        SteerTask {
            task_id: crewmate.session.task_id,
            text: "second message".to_owned(),
        },
    )
    .await
    .expect("steer");
    let script = dir.join("assistant-script.json");
    let log = dir.join("assistant.jsonl");
    hang_at_startup(&script);
    let starts = processes::agent_pids(&log).len();
    let (quit_tx, quit_rx) = tokio::sync::oneshot::channel::<()>();
    let retry = tokio::spawn(seat.retry_if_down_unless_quit(
        Arc::clone(&crewmate.store),
        scripted_runtime(&script, &log),
        crew_runtimes(dir),
        async {
            let _ = quit_rx.await;
        },
    ));
    wait_for(
        || processes::agent_pids(&log).len() > starts,
        "the assistant to start again",
    );

    quit_tx.send(()).expect("quit");
    let seat = tokio::time::timeout(support::DEADLINE, retry)
        .await
        .expect("the quit does not wait for the assistant to start")
        .expect("retry task");

    assert!(seat.is_none());
    assert_agents_end(dir);
    let pending = crewmate.pending();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].delivery_attempts, 1);
    assert_eq!(pending[1].id, queued.id);
    assert_eq!(pending[1].delivery_attempts, 0);
    assert_eq!(crewmate.prompts(), prompts);
    assert_eq!(crewmate.state(), SessionState::Active);
    crewmate.store.close().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_while_the_assistant_is_starting_stops_the_core() {
    let crewmate = WaitingCrewmate::after_a_normal_quit().await;
    let dir = crewmate.dir.path();
    let log = dir.join("assistant.jsonl");
    hang_at_startup(&dir.join("assistant-script.json"));
    let starts = processes::agent_pids(&log).len();
    let prompts = crewmate.prompts();
    let mut core = support::start_command(dir, support::core_command(dir, &crewmate.data()));
    wait_for(
        || processes::agent_pids(&log).len() > starts && crewmate.prompts() > prompts,
        "the assistant to start and the crewmate to be asked again",
    );

    let interrupted = std::process::Command::new("kill")
        .arg("-INT")
        .arg(core.child.id().to_string())
        .status()
        .expect("send the first SIGINT");
    assert!(interrupted.success());
    let status = interrupt_core(&mut core);

    assert!(status.success(), "{status}\n{}", core.stderr());
    assert!(core.stdout().contains("crewdeck core stopped"));
    assert!(!core.stdout().contains("press Ctrl-C to stop"));
    assert_agents_end(dir);
    assert_eq!(crewmate.pending()[0].delivery_attempts, 1);
    assert_eq!(crewmate.state(), SessionState::Active);
    crewmate.store.close().await;
}

#[cfg(unix)]
#[test]
fn ctrl_c_while_the_sign_in_check_hangs_ends_it_with_its_child_process() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("agent");
    let child = dir.path().join("child");
    std::fs::write(
        &program,
        format!(
            "#!/bin/sh\nsleep 600 &\necho $! > '{}'\nwait\n",
            child.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut command = support::cli_command(&dir.path().join("data"));
    command.arg("run").env(
        "CREWDECK_ASSISTANT_COMMAND",
        json!([program.to_string_lossy()]).to_string(),
    );
    let mut core = support::start_command(dir.path(), command);
    wait_for(
        || std::fs::read_to_string(&child).is_ok_and(|pid| pid.ends_with('\n')),
        "the sign-in check to start",
    );
    let pid = std::fs::read_to_string(&child)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let asked = std::time::Instant::now();
    let status = interrupt_core(&mut core);

    assert!(status.success(), "{status}\n{}", core.stderr());
    assert!(
        asked.elapsed() < std::time::Duration::from_secs(10),
        "the quit waited for the check: {:?}",
        asked.elapsed()
    );
    assert!(core.stdout().contains("crewdeck core stopped"));
    wait_for(
        || !processes::process_running(pid),
        "the child process of the check to end",
    );
}

#[cfg(target_os = "linux")]
fn library_paths_seen_by_programs(own: &str) -> std::collections::BTreeSet<String> {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("temp dir");
    let root = dir.path().canonicalize().expect("real temp dir");
    let app_image = root.join("mount");
    let (programs, agents) = (root.join("programs"), root.join("agents"));
    let (seen, repo) = (root.join("seen"), root.join("repo"));
    for folder in [&app_image.join("usr/bin"), &programs, &agents] {
        std::fs::create_dir_all(folder).expect("create folder");
    }
    init_repo(&repo);
    let cli = app_image.join("usr/bin/crewdeck-cli");
    std::fs::hard_link(env!("CARGO_BIN_EXE_crewdeck-cli"), &cli).expect("link the program");
    let path = std::env::var_os("PATH").expect("search path");
    let real_git = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .expect("git on the search path");
    let stand_in = |file: &std::path::Path, name: &str, start: &str| {
        let body = format!(
            "echo \"{name} ${{LD_LIBRARY_PATH-unset}} ${{PYTHONHOME-unset}}\" >> '{}'\n{start}",
            seen.display()
        );
        let written = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$2\" > \"$1\" && chmod 755 \"$1\"",
                "write_stand_in",
            ])
            .arg(file)
            .arg(body)
            .status()
            .expect("run the script writer");
        assert!(written.success());
    };
    stand_in(
        &programs.join("git"),
        "git",
        &format!("exec '{}' \"$@\"", real_git.display()),
    );
    stand_in(
        &programs.join("shell"),
        "shell",
        &format!(
            "PATH=\"{}:$PATH\"\nexport PATH\nexec /bin/sh -c \"$2\"",
            agents.display()
        ),
    );
    stand_in(
        &agents.join("stand-in-agent"),
        "agent",
        &format!("exec '{}' \"$@\"", fake_agent_path().display()),
    );
    let script = root.join("script.json");
    write_script(&script, "session", &["sonnet"], &json!([immediate_turn()]));
    let agent = json!([
        "stand-in-agent",
        "--script",
        script,
        "--log",
        root.join("agent.jsonl")
    ])
    .to_string();
    let search_path =
        std::env::join_paths(std::iter::once(programs.clone()).chain(std::env::split_paths(&path)))
            .expect("join search path");
    let mut command = std::process::Command::new(cli);
    command
        .arg("--data-dir")
        .arg(root.join("data"))
        .arg("--project")
        .arg(&repo)
        .arg("run")
        .env_remove(crewdeck_types::AGENT_SESSION_VAR)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("APPDIR", &app_image)
        .env(
            "LD_LIBRARY_PATH",
            format!("{}/usr/lib/:{own}", app_image.display()),
        )
        .env("PYTHONHOME", app_image.join("usr"))
        .env("PATH", search_path)
        .env("SHELL", programs.join("shell"))
        .env("CREWDECK_ASSISTANT_COMMAND", &agent)
        .env("CREWDECK_CREW_COMMAND", &agent);
    let core = support::start_command(&root, command);
    support::wait_for_ready(&core);
    let lines = || std::fs::read_to_string(&seen).unwrap_or_default();
    wait_for(
        || {
            ["git ", "shell ", "agent "]
                .iter()
                .all(|name| lines().contains(name))
        },
        "every stand-in program to start",
    );
    drop(core);
    lines().lines().map(str::to_owned).collect()
}

#[cfg(target_os = "linux")]
#[test]
fn programs_started_from_an_app_image_get_the_users_own_library_path() {
    for (own, expected) in [("", "unset"), ("/opt/own/lib", "/opt/own/lib")] {
        let seen = library_paths_seen_by_programs(own);
        let wanted = ["agent", "git", "shell"].map(|name| format!("{name} {expected} unset"));
        assert!(seen.iter().eq(wanted.iter()), "{seen:?}");
    }
}

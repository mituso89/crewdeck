#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::sync::Arc;

use crewdeck_acp::{AcpRuntime, AgentProfile, Launch, SteerMode};
use crewdeck_store::Store;
use crewdeck_types::{InboxMessageBody, InboxRecipient, SteerTask, SubmitText};
use serde_json::{Value, json};
use support::{
    fake_agent_path, git_output, immediate_turn, init_repo, mcp_results, read_log_lines,
    received_prompts, run_cli, start_core, wait_for, write_script,
};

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

fn tasks_json(data: &std::path::Path, repo: &std::path::Path) -> Vec<Value> {
    let repo = repo.to_string_lossy().into_owned();
    let output = run_cli(data, &["tasks", "--json", "--project", &repo]);
    assert!(
        output.status.success(),
        "tasks failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("tasks json")
}

fn cards_json(data: &std::path::Path, repo: &std::path::Path) -> Vec<Value> {
    let repo = repo.to_string_lossy().into_owned();
    let output = run_cli(data, &["cards", "--json", "--project", &repo]);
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
    wait_for(|| !cards_json(&data, &repo).is_empty(), "the decision card");
    let cards = cards_json(&data, &repo);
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

    let tasks = tasks_json(&data, &repo);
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
    let branch = format!("crewdeck/task/{task_id}");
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
            tasks_json(&data, &repo)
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
    let open = cards_json(&data, &repo);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["shape"]["kind"], "note");
    assert_eq!(open[0]["title"], "Merged: Add hello.txt");
    let receipt_id = open[0]["id"].as_str().expect("receipt id").to_owned();

    answer(&data, &receipt_id, "ack");
    assert_eq!(cards_json(&data, &repo), Vec::<Value>::new());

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
    let tasks = tasks_json(&data, &repo);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_queued_crew_message_is_not_delivered_while_the_assistant_is_stopping() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&data).expect("data dir");
    init_repo(&repo);
    let assistant_script = dir.path().join("assistant-script.json");
    let assistant_log = dir.path().join("assistant.jsonl");
    write_script(
        &assistant_script,
        "assistant-session",
        &json!([create_spawn_turn(), immediate_turn(), immediate_turn()]),
    );
    let mut script: Value =
        serde_json::from_slice(&std::fs::read(&assistant_script).expect("assistant script"))
            .expect("assistant script json");
    script["sessionClose"] = json!({"sleepMs":10_000});
    std::fs::write(&assistant_script, script.to_string()).expect("slow close script");
    let crew_script = dir.path().join("crew-script.json");
    let crew_log = dir.path().join("crew.jsonl");
    write_script(
        &crew_script,
        "crew-session",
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
        scripted_runtime(&assistant_script, &assistant_log),
        scripted_runtime(&crew_script, &crew_log),
    )
    .await;
    assert_eq!(seat.down_reason(), None);
    crewdeck_core::submit_text(
        &store,
        SubmitText {
            project_id: project.id,
            text: "add hello.txt".to_owned(),
        },
    )
    .await
    .expect("submit");

    let reader = store.reader().expect("reader");
    wait_for(
        || !reader.open_cards().expect("open cards").is_empty(),
        "the crewmate's permission card",
    );
    let card = reader.open_cards().expect("open cards").remove(0);
    let session = reader.open_sessions().expect("open sessions").remove(0);
    let recipient = InboxRecipient::CrewSession {
        session_id: session.id,
    };
    let (queued, _) = crewdeck_core::steer_task(
        &store,
        SteerTask {
            task_id: session.task_id,
            text: "second message".to_owned(),
        },
    )
    .await
    .expect("steer");
    wait_for(
        || {
            reader
                .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
                .expect("assistant inbox")
                .is_empty()
        },
        "the assistant to be idle",
    );

    let shutdown = tokio::spawn(seat.shutdown());
    wait_for(
        || {
            read_log_lines(&assistant_log)
                .iter()
                .any(|line| line["message"]["method"] == "session/close")
        },
        "the assistant to be stopping",
    );
    store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .expect("answer");
    wait_for(
        || {
            reader
                .unacknowledged_inbox_messages(&recipient)
                .expect("crew inbox")
                .iter()
                .all(|message| message.id == queued.id)
        },
        "the running turn to end",
    );
    assert!(!shutdown.is_finished());
    shutdown.await.expect("shutdown");

    let pending = reader
        .unacknowledged_inbox_messages(&recipient)
        .expect("crew inbox");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, queued.id);
    assert!(matches!(
        &pending[0].body,
        InboxMessageBody::UserText { text } if text == "second message"
    ));
    assert_eq!(pending[0].delivery_attempts, 0);
    assert_eq!(received_prompts(&read_log_lines(&crew_log)).len(), 1);
    store.close().await;
}

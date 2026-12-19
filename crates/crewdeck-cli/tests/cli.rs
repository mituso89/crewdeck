#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::time::Duration;

use crewdeck_core::DataDirLock;
use crewdeck_store::Store;
use crewdeck_types::{CardShape, DecisionOption};
use serde_json::json;
use support::{immediate_turn, run_cli, start_core};

#[test]
fn say_without_a_running_core_fails_with_one_stderr_line() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let output = run_cli(&data, &["say", "hello"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("no crewdeck core is running with data folder"),
        "{stderr}"
    );
}

#[test]
fn reads_on_a_fresh_data_dir_are_empty_and_create_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let tasks = run_cli(&data, &["tasks"]);
    let cards = run_cli(&data, &["cards"]);

    assert!(tasks.status.success());
    assert_eq!(String::from_utf8_lossy(&tasks.stdout), "No tasks.\n");
    assert!(cards.status.success());
    assert_eq!(String::from_utf8_lossy(&cards.stdout), "No open cards.\n");
    assert!(!data.exists());
}

#[test]
fn plain_reads_keep_each_head_on_one_line_with_escaped_whitespace() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open(data.join(crewdeck_core::DB_FILE)).expect("open store");
    let project = runtime
        .block_on(store.writer().create_project("multi", "/multi"))
        .expect("project");
    let task = runtime
        .block_on(
            store
                .writer()
                .create_task(project.id, "Write\thello\r\nfile", ""),
        )
        .expect("task");
    let card = runtime
        .block_on(store.writer().emit_card(
            task.id,
            "Permission: printf 'hi\n' > hello.txt",
            "<p>first</p>\n<p>second</p>",
            CardShape::Decision {
                options: vec![DecisionOption {
                    id: "allow".to_owned(),
                    label: "Allow\nonce".to_owned(),
                    recommended: true,
                }],
                answer: None,
                expired_at_ms: None,
            },
        ))
        .expect("card");
    runtime.block_on(store.close());

    let tasks = run_cli(&data, &["tasks"]);
    let cards = run_cli(&data, &["cards"]);
    let cards_json = run_cli(&data, &["cards", "--json"]);

    assert!(tasks.status.success());
    assert_eq!(
        String::from_utf8_lossy(&tasks.stdout),
        format!("{}  waiting  multi  Write\\thello\\r\\nfile\n", task.id)
    );
    assert!(cards.status.success());
    let cards_stdout = String::from_utf8_lossy(&cards.stdout);
    assert_eq!(
        cards_stdout.lines().collect::<Vec<_>>(),
        [
            format!(
                "{}  decision  Write\\thello\\r\\nfile  Permission: printf 'hi\\n' > hello.txt",
                card.id
            )
            .as_str(),
            "  options: allow (Allow\\nonce) recommended",
            "  body: <p>first</p>",
            "  <p>second</p>",
        ]
    );
    let parsed: Vec<serde_json::Value> =
        serde_json::from_slice(&cards_json.stdout).expect("cards json");
    assert_eq!(parsed[0]["title"], card.title);
}

#[test]
fn a_second_run_on_the_same_data_dir_fails_while_the_first_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let turns = json!([immediate_turn()]);
    let mut core = start_core(dir.path(), &data, &turns, &turns);

    let output = run_cli(&data, &["run"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("crewdeck is already running on this data folder"),
        "{stderr}"
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        core.child.try_wait().unwrap().is_none(),
        "the first core stopped\nstdout:\n{}\nstderr:\n{}",
        core.stdout(),
        core.stderr()
    );
}

#[test]
fn filtering_by_an_unregistered_project_is_a_one_line_error() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    support::init_repo(&repo);
    assert_eq!(
        support::git_output(&repo, &["log", "-1", "--format=%s"]),
        "initial"
    );

    let output = run_cli(&data, &["tasks", "--project", repo.to_str().unwrap()]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("no project is registered for"), "{stderr}");
}

#[test]
fn an_unknown_flag_is_a_usage_error_with_one_stderr_line() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let output = run_cli(&data, &["--wat", "tasks"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("unexpected argument"), "{stderr}");
}

#[test]
fn answering_an_unknown_card_fails_with_one_stderr_line() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let turns = json!([immediate_turn()]);
    let _core = start_core(dir.path(), &data, &turns, &turns);

    let output = run_cli(
        &data,
        &["answer", "00000000-0000-0000-0000-000000000000", "ship"],
    );

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("card 00000000-0000-0000-0000-000000000000 not found"),
        "{stderr}"
    );
}

#[test]
fn stale_control_files_from_a_killed_core_do_not_block_the_next_run() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    support::init_repo(&repo);
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("cli-control.json"),
        r#"{"url":"http://127.0.0.1:1","token":"junk-token"}"#,
    )
    .unwrap();
    std::fs::write(data.join("cli-control.json.tmp"), "junk").unwrap();
    let turns = json!([immediate_turn()]);
    let _core = start_core(dir.path(), &data, &turns, &turns);

    let output = run_cli(
        &data,
        &["say", "hello", "--project", repo.to_str().unwrap()],
    );

    assert!(
        output.status.success(),
        "say failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let control: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(data.join("cli-control.json")).expect("control file"),
    )
    .expect("control json");
    assert_ne!(control["token"], "junk-token");
    assert!(!data.join("cli-control.json.tmp").exists());
}

#[test]
fn the_control_file_is_private_and_the_token_never_appears_in_output() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let turns = json!([immediate_turn()]);
    let core = start_core(dir.path(), &data, &turns, &turns);
    let control_path = data.join("cli-control.json");
    support::wait_for(|| control_path.exists(), "the control file");
    let control: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&control_path).expect("control file"))
            .expect("control json");
    let token = control["token"].as_str().expect("token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&control_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    let tasks = run_cli(&data, &["tasks"]);
    let cards = run_cli(&data, &["cards"]);
    let mut captured = String::new();
    for output in [tasks, cards] {
        captured.push_str(&String::from_utf8_lossy(&output.stdout));
        captured.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    captured.push_str(&core.stdout());
    captured.push_str(&core.stderr());
    let mate_lines = support::read_log_lines(&dir.path().join("mate.jsonl"));
    assert!(support::mcp_results(&mate_lines, "create_task").is_empty());
    assert!(support::received_prompts(&mate_lines).is_empty());
    assert!(
        !captured.contains(token),
        "the control token appeared in captured output"
    );
}

#[test]
fn a_data_folder_held_without_a_control_server_refuses_run_and_say_but_serves_reads() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open(data.join(crewdeck_core::DB_FILE)).expect("open store");
    let project = runtime
        .block_on(store.writer().create_project("held", "/held"))
        .expect("project");
    let task = runtime
        .block_on(store.writer().create_task(project.id, "Held task", ""))
        .expect("task");
    let lock = DataDirLock::acquire(&data).expect("lock");

    let run = run_cli(&data, &["run"]);
    let say = run_cli(&data, &["say", "hello"]);
    let tasks_json = run_cli(&data, &["tasks", "--json"]);
    let tasks_plain = run_cli(&data, &["tasks"]);
    let cards = run_cli(&data, &["cards", "--json"]);

    for (output, expected) in [
        (&run, "crewdeck is already running on this data folder"),
        (&say, "without a CLI control server"),
    ] {
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
    }
    assert!(!data.join("cli-control.json").exists());
    assert!(
        tasks_json.status.success(),
        "{}",
        String::from_utf8_lossy(&tasks_json.stderr)
    );
    let tasks: Vec<serde_json::Value> =
        serde_json::from_slice(&tasks_json.stdout).expect("tasks json");
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0]["id"], task.id.to_string());
    assert!(tasks_plain.status.success());
    assert!(String::from_utf8_lossy(&tasks_plain.stdout).contains("Held task"));
    assert!(cards.status.success());
    assert_eq!(String::from_utf8_lossy(&cards.stdout).trim(), "[]");
    drop(lock);
    runtime.block_on(store.close());
}

#[test]
fn a_stale_control_file_under_a_held_lock_is_never_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let dead_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    std::fs::write(
        data.join("cli-control.json"),
        format!(r#"{{"url":"http://127.0.0.1:{dead_port}","token":"stale-token"}}"#),
    )
    .unwrap();
    let lock = DataDirLock::acquire(&data).expect("lock");

    let say = run_cli(&data, &["say", "hello"]);
    let answer = run_cli(
        &data,
        &["answer", "00000000-0000-0000-0000-000000000000", "ack"],
    );

    for output in [&say, &answer] {
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.contains("crewdeck is already running on this data folder")
                && stderr.contains("without a CLI control server"),
            "{stderr}"
        );
    }
    drop(lock);
}

#[test]
fn a_run_that_fails_on_a_bad_agent_command_leaves_no_control_file() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");

    let mut command = support::cli_command(&data);
    command.arg("run").env("CREWDECK_CREW_COMMAND", "not json");
    let output = support::run_command(
        command,
        support::DEADLINE,
        "crewdeck-cli run with a bad agent command",
    );

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("CREWDECK_CREW_COMMAND must be a JSON array of strings"),
        "{stderr}"
    );
    assert!(!data.join("cli-control.json").exists());
    assert!(!data.join("cli-control.json.tmp").exists());
}

#[test]
fn a_damaged_database_is_a_one_line_error_and_the_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let db = data.join(crewdeck_core::DB_FILE);
    {
        let store = Store::open(&db).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let writer = store.writer();
            let project = writer
                .create_project("demo", "/repos/demo")
                .await
                .unwrap();
            for index in 0..5 {
                writer
                    .create_task(project.id, format!("task {index}"), "brief")
                    .await
                    .unwrap();
            }
            store.close().await;
        });
    }
    let length = std::fs::metadata(&db).unwrap().len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&db)
        .unwrap()
        .set_len(length / 2)
        .unwrap();
    let before = std::fs::read(&db).unwrap();

    let output = run_cli(&data, &["run"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.starts_with("crewdeck-cli: "), "{stderr}");
    assert!(stderr.contains("damaged"), "{stderr}");
    assert_eq!(std::fs::read(&db).unwrap(), before, "file was modified");
}

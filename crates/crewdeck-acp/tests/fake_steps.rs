mod support;

use std::io::Write;
use std::process::{Command, Stdio};

use crewdeck_acp::{AgentRuntime, AgentSession, PermissionDecision, TurnOutcome};
use serde_json::json;
use support::{FakeFixture, base_script, close_session, decision_handler};

#[expect(clippy::panic, reason = "test timeouts fail with the fake agent log")]
async fn prompt_bounded(
    session: &impl AgentSession,
    fixture: &FakeFixture,
    text: &str,
) -> crewdeck_acp::Result<TurnOutcome> {
    match tokio::time::timeout(
        std::time::Duration::from_secs(90),
        session.prompt(text.to_owned()),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            let log = std::fs::read_to_string(&fixture.log)
                .unwrap_or_else(|error| format!("<fake log unavailable: {error}>"));
            panic!("prompt timed out; fake agent log:\n{log}");
        }
    }
}

#[tokio::test]
async fn write_file_and_run_steps_work_in_the_session_cwd() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps":[
                {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
                {"type":"run","program":"git","args":["status","--short"]}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])));
    let init = Command::new("git")
        .current_dir(&fixture.cwd)
        .args(["init", "-b", "main"])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();

    let outcome = prompt_bounded(&started.session, &fixture, "work")
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, crewdeck_acp::StopReason::EndTurn);
    assert_eq!(
        std::fs::read_to_string(fixture.cwd.join("hello.txt")).unwrap(),
        "hello\n"
    );
    let lines = fixture.log_lines();
    assert!(lines.iter().any(|line| line["type"] == "wroteFile"));
    let run = lines
        .iter()
        .find(|line| line["type"] == "runResult")
        .unwrap();
    assert_eq!(run["program"], "git");
    assert_eq!(run["status"], 0);
    assert!(
        run["stdout"].as_str().unwrap().contains("?? hello.txt"),
        "{run}"
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn a_run_step_child_does_not_inherit_the_agent_stdin() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps":[
                {"type":"run","program":"git","args":["hash-object","--stdin"]}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();

    let outcome = prompt_bounded(&started.session, &fixture, "work")
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, crewdeck_acp::StopReason::EndTurn);
    let lines = fixture.log_lines();
    let run = lines
        .iter()
        .find(|line| line["type"] == "runResult")
        .unwrap();
    assert_eq!(run["status"], 0);
    assert_eq!(
        run["stdout"].as_str().unwrap().trim(),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn a_failing_run_step_answers_the_prompt_with_an_error() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps":[
                {"type":"run","program":"crewdeck-no-such-program-xyz","args":[]}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();

    let error = prompt_bounded(&started.session, &fixture, "work")
        .await
        .unwrap_err();

    assert!(
        error.to_string().contains("crewdeck-no-such-program-xyz"),
        "{error}"
    );
    let lines = fixture.log_lines();
    let failure = lines
        .iter()
        .find(|line| line["type"] == "stepFailed")
        .unwrap();
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("crewdeck-no-such-program-xyz"),
        "{failure}"
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn a_once_step_is_skipped_when_a_new_process_repeats_the_same_turn() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {
            "steps":[
                {"type":"writeFile","path":"once.txt","contents":"once\n","once":true}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    prompt_bounded(&started.session, &fixture, "first")
        .await
        .unwrap();
    close_session(started.session.clone()).await;
    let path = fixture.cwd.join("once.txt");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "once\n");
    std::fs::remove_file(&path).unwrap();

    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    prompt_bounded(&started.session, &fixture, "second")
        .await
        .unwrap();
    close_session(started.session.clone()).await;

    assert!(!path.exists());
    let once_entries = fixture
        .log_lines()
        .iter()
        .filter(|line| line["type"] == "once" && line["turn"] == 0 && line["step"] == 0)
        .count();
    assert_eq!(once_entries, 1);
}

#[test]
fn stdin_eof_stops_the_agent_even_while_a_turn_is_sleeping() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("script.json");
    let log = dir.path().join("agent.jsonl");
    std::fs::write(
        &script,
        serde_json::to_string(&json!({
            "sessionNew":{"sessionId":"sleep-session"},
            "turns":[{"steps":[{"type":"sleepMs","ms":60000}],"response":{"stopReason":"end_turn","usage":null}}]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_crewdeck-fake-acp-agent"))
        .arg("--script")
        .arg(&script)
        .arg("--log")
        .arg(&log)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let cwd = dir.path().join("cwd");
    let mut stdin = child.stdin.take().unwrap();
    for message in [
        json!({"jsonrpc":"2.0","id":"1","method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","id":"2","method":"session/new","params":{"cwd":cwd,"mcpServers":[]}}),
        json!({"jsonrpc":"2.0","id":"3","method":"session/prompt","params":{"sessionId":"sleep-session","prompt":[{"type":"text","text":"go"}]}}),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    stdin.flush().unwrap();
    drop(stdin);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the fake agent did not exit after stdin closed");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[tokio::test]
async fn model_turns_replace_the_default_turns_for_that_model() {
    let mut script = base_script(&json!([
        {"response":{"stopReason":"end_turn","usage":null}}
    ]));
    script["modelTurns"] = json!({
        "opus":[{"response":{"stopReason":"cancelled","usage":null}}]
    });
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime();
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.model = Some("opus".to_owned());
    let started = runtime.new_session(request).await.unwrap();

    let outcome = prompt_bounded(&started.session, &fixture, "review")
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, crewdeck_acp::StopReason::Cancelled);
    close_session(started.session.clone()).await;

    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let outcome = prompt_bounded(&started.session, &fixture, "build")
        .await
        .unwrap();
    assert_eq!(outcome.stop_reason, crewdeck_acp::StopReason::EndTurn);
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn a_unique_marker_in_the_session_id_never_repeats_when_a_pid_is_reused() {
    let mut script = base_script(&json!([
        {"response":{"stopReason":"end_turn","usage":null}}
    ]));
    script["sessionNew"]["sessionId"] = json!("fake-{unique}");
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime();
    let first = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let first_id = first.session.acp_session_id().to_owned();
    close_session(first.session.clone()).await;
    let runtime = fixture.runtime();
    let second = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let second_id = second.session.acp_session_id().to_owned();
    close_session(second.session.clone()).await;

    assert_ne!(first_id, second_id);
    assert!(first_id.starts_with("fake-"));
    assert!(second_id.starts_with("fake-"));
    for line in fixture.log_lines() {
        if let Some(pid) = line["pid"].as_u64() {
            assert_ne!(first_id, format!("fake-{pid}"));
            assert_ne!(second_id, format!("fake-{pid}"));
        }
    }
}

#[tokio::test]
async fn close_reports_when_the_transport_died_before_the_close_request() {
    let fixture = FakeFixture::new(&base_script(&json!([])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let pid = fixture
        .log_lines()
        .iter()
        .find(|line| line["type"] == "start")
        .and_then(|line| line["pid"].as_u64())
        .expect("fake agent pid")
        .to_string();
    let status = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).status()
    } else {
        Command::new("kill").args(["-9", &pid]).status()
    };
    assert!(status.expect("run kill").success(), "kill fake agent");
    let watcher = started.session.clone();
    tokio::time::timeout(std::time::Duration::from_secs(5), async move {
        while !watcher.is_closed() {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("fake agent close was not observed");

    let outcome = started.session.close().await.unwrap();

    assert_eq!(outcome, crewdeck_acp::CloseOutcome::NotSent);
    assert!(
        fixture
            .log_lines()
            .iter()
            .all(|line| line["message"]["method"] != "session/close")
    );
}

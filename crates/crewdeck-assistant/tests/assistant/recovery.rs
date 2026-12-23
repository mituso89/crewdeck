use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::AgentProfile;
use crewdeck_assistant::{
    Assistant, AssistantConfig, AssistantEvent, INTERRUPTED_CARD_TITLE, MAX_TURN_ATTEMPTS,
    TURN_RETRY_DELAY, UNHANDLED_CARD_TITLE,
};
use crewdeck_types::{Card, CardShape, Task, TaskState};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::support::{
    Fixture, TEST_START_MS, WAIT, base_script, fake_agent_path, immediate_turn, mcp_results,
    read_log_lines, received_prompts,
};

fn failing_turn() -> Value {
    json!({"steps":[],"error":{"code":-32603,"message":"model overloaded"}})
}

fn delay_ms(delay: Duration) -> i64 {
    i64::try_from(delay.as_millis()).expect("delay fits in i64")
}

async fn next_failure(events: &mut broadcast::Receiver<AssistantEvent>) -> (String, Option<i64>) {
    tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.expect("assistant events") {
                AssistantEvent::TurnFailed {
                    error, retry_at_ms, ..
                } => return (error, retry_at_ms),
                _ => continue,
            }
        }
    })
    .await
    .expect("timed out waiting for a failed turn")
}

fn cards(fixture: &Fixture, task: &Task) -> Vec<Card> {
    fixture
        .store
        .reader()
        .expect("reader")
        .cards(task.id)
        .expect("cards")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_turn_is_retried_on_the_clock_with_the_preamble_and_then_handled() {
    let fixture = Fixture::new(
        &json!([failing_turn(), immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    let mut events = assistant.subscribe();
    fixture.post_user("please build the feature").await;

    let (error, retry_at_ms) = next_failure(&mut events).await;
    assert!(error.contains("model overloaded"), "{error}");
    assert_eq!(
        retry_at_ms,
        Some(TEST_START_MS + delay_ms(TURN_RETRY_DELAY))
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        1
    );
    assert_eq!(fixture.assistant_messages().len(), 1);

    fixture.clock.advance_to(retry_at_ms.expect("a retry time"));
    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() == 2)
        .await;
    let prompts = received_prompts(&lines);
    assert!(
        prompts[1].starts_with("You are the assistant in crewdeck"),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("please build the feature"));
    fixture.wait_for_assistant_empty().await;
    assert!(fixture.tasks().is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_keeps_failing_becomes_a_note_card_for_the_user() {
    let failures = vec![failing_turn(); usize::try_from(MAX_TURN_ATTEMPTS).expect("attempts")];
    let fixture = Fixture::new(&json!(failures), &json!([immediate_turn()])).await;
    let (assistant, crew) = fixture.start().await;
    let mut events = assistant.subscribe();
    fixture.post_user("please build the feature").await;

    let mut expected_retry = TEST_START_MS;
    for attempt in 1..MAX_TURN_ATTEMPTS {
        let (_, retry_at_ms) = next_failure(&mut events).await;
        expected_retry += delay_ms(TURN_RETRY_DELAY) * 2_i64.pow(attempt - 1);
        assert_eq!(retry_at_ms, Some(expected_retry));
        assert_eq!(fixture.assistant_messages().len(), 1);
        assert!(fixture.tasks().is_empty());
        fixture.clock.advance_to(expected_retry);
    }
    let (error, retry_at_ms) = next_failure(&mut events).await;
    assert_eq!(retry_at_ms, None);
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "please build the feature");
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    assert!(matches!(notes[0].shape, CardShape::Note));
    assert!(
        notes[0].body_html.contains(&error),
        "{}",
        notes[0].body_html
    );
    assert!(notes[0].body_html.contains("model overloaded"));
    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        usize::try_from(MAX_TURN_ATTEMPTS).expect("attempts")
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_an_assistant_decision_wakes_it_with_the_chosen_label() {
    let ask_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Pick a database",
                "brief":"choose storage"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Which database?",
                "bodyHtml":"<p>Pick one.</p>",
                "shape":{"kind":"decision","options":[
                    {"id":"pg","label":"Use Postgres"},
                    {"id":"lite","label":"Use SQLite"}
                ]}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([ask_turn, immediate_turn()]), &json!([])).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("set up storage").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "post_card").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;
    let posted = &mcp_results(&lines, "post_card")[0]["result"]["structuredContent"];
    let card_id = serde_json::from_value(posted["id"].clone()).expect("card id");
    fixture
        .store
        .writer()
        .answer_decision(card_id, "lite", Some("keep it small".to_owned()))
        .await
        .expect("answer decision");

    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() == 2)
        .await;
    let prompts = received_prompts(&lines);
    assert!(
        prompts[1].contains("The user answered a decision card on this task."),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("Which database?"), "{}", prompts[1]);
    assert!(prompts[1].contains("Use SQLite"), "{}", prompts[1]);
    assert!(prompts[1].contains("keep it small"), "{}", prompts[1]);
    assert!(prompts[1].contains("Pick a database"), "{}", prompts[1]);
    fixture.wait_for_assistant_empty().await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_session_turns_off_every_built_in_tool() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([])).await;
    let (assistant, crew) = fixture.start().await;
    let config: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.dir.path().join("assistant-state/devin-config.json"))
            .expect("devin config"),
    )
    .expect("devin config json");
    let denied: Vec<&str> = config["permissions"]["deny"]
        .as_array()
        .expect("deny rules")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for tool in [
        "read",
        "grep",
        "glob",
        "write",
        "edit",
        "exec",
        "fetch",
        "web_search",
    ] {
        assert!(denied.contains(&tool), "{config}");
    }
    assert!(config["permissions"]["ask"].is_null(), "{config}");
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codex_is_refused_as_assistant() {
    for profile in [AgentProfile::codex()] {
        let agent = profile.agent;
        let fixture = Fixture::new(&json!([immediate_turn()]), &json!([])).await;
        let crew = fixture.supervisor();
        let result = Assistant::start(
            Arc::clone(&fixture.store),
            Arc::clone(&fixture.mcp),
            fixture.assistant_runtime_for(profile),
            crew.clone(),
            fixture.assistant_config(),
        )
        .await;
        let Err(error) = result else {
            panic!("{agent} must not start as the assistant");
        };
        assert!(
            matches!(
                error,
                crewdeck_assistant::Error::Agent(crewdeck_acp::Error::BuiltInToolsUnsupported {
                    agent: refused
                }) if refused == agent
            ),
            "{error}"
        );
        assert!(!fixture.assistant_log.exists());
        fixture.stop_without_assistant(crew).await;
    }
}

fn claude_config(fixture: &Fixture) -> AssistantConfig {
    AssistantConfig {
        model: None,
        mode: None,
        ..fixture.assistant_config()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn claude_runs_the_assistant_and_reads_state_with_every_built_in_tool_off() {
    let turn = json!({
        "steps":[{"type":"mcpCall","tool":"read_state","arguments":{}}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([turn]), &json!([])).await;
    let crew = fixture.supervisor();
    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime_for(AgentProfile::claude()),
        crew.clone(),
        claude_config(&fixture),
    )
    .await
    .expect("claude assistant");
    fixture.post_user("what is going on?").await;
    fixture.wait_for_assistant_empty().await;

    let lines = read_log_lines(&fixture.assistant_log);
    assert_eq!(mcp_results(&lines, "read_state").len(), 1);
    for request in lines
        .iter()
        .filter(|line| line["message"]["method"] == "session/new")
    {
        assert_eq!(
            request["message"]["params"]["_meta"]["claudeCode"]["options"]["tools"],
            json!([])
        );
    }
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_assistant_whose_tools_are_not_off_does_not_start_and_is_not_retried() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([])).await;
    let mut script = base_script("assistant-session", &json!([immediate_turn()]));
    script["startCheckInit"] = json!({"tools":["Bash"]});
    fixture.replace_assistant_script(&script);
    let crew = fixture.supervisor();
    let result = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime_for(AgentProfile::claude()),
        crew.clone(),
        claude_config(&fixture),
    )
    .await;
    let Err(error) = result else {
        panic!("an assistant with a shell must not start");
    };
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::ToolsNotLimited { .. })
        ),
        "{error}"
    );
    let starts = read_log_lines(&fixture.assistant_log)
        .iter()
        .filter(|line| line["type"] == "start")
        .count();
    assert_eq!(starts, 1);
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_temporary_startup_failure_is_retried_and_then_handles_the_queued_message() {
    let create_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Fix the login page",
                "brief":"make login work"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([create_turn]), &json!([])).await;
    let working = base_script("assistant-session", &json!([create_turn]));
    let mut down = working.clone();
    down["sessionNew"]["error"] = json!({"code":-32603,"message":"service unavailable"});
    fixture.replace_assistant_script(&down);
    let queued = fixture.post_user("fix the login page").await;
    let crew = fixture.supervisor();
    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime(),
        crew.clone(),
        fixture.assistant_config(),
    )
    .await
    .expect("a temporary startup failure keeps the seat");
    let mut events = assistant.subscribe();

    let reason = tokio::time::timeout(WAIT, async {
        loop {
            if let AssistantEvent::Restarting { reason, .. } =
                events.recv().await.expect("assistant events")
            {
                return reason;
            }
        }
    })
    .await
    .expect("timed out waiting for a startup retry");
    assert!(reason.contains("service unavailable"), "{reason}");
    let pending = fixture.assistant_messages();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, queued.id);
    assert!(fixture.tasks().is_empty());
    assert!(received_prompts(&read_log_lines(&fixture.assistant_log)).is_empty());

    fixture.replace_assistant_script(&working);
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Fix the login page");
    assert_eq!(tasks[0].state, TaskState::Queued);
    assert!(cards(&fixture, &tasks[0]).is_empty());
    let prompts = received_prompts(&read_log_lines(&fixture.assistant_log));
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("fix the login page"), "{}", prompts[0]);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_does_not_wait_for_an_assistant_that_is_starting_again() {
    let fixture = Fixture::new(
        &json!([{"steps":[{"type":"exit"}],"response":{"stopReason":"end_turn","usage":null}}]),
        &json!([]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    let mut hanging = base_script("assistant-session", &json!([immediate_turn()]));
    hanging["initialize"]["sleepMs"] = json!(600_000);
    fixture.replace_assistant_script(&hanging);
    let queued = fixture.post_user("fix the login page").await;
    fixture
        .wait_for_assistant_log(|lines| {
            lines.iter().filter(|line| line["type"] == "start").count() == 2
        })
        .await;

    tokio::time::timeout(Duration::from_secs(60), assistant.shutdown())
        .await
        .expect("the shutdown does not wait for the assistant to start")
        .expect("assistant shutdown");

    let pending = fixture.assistant_messages();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, queued.id);
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_agent_at_startup_is_lasting_and_names_the_install_step() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let crew = fixture.supervisor();
    let result = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime_at(&fixture.dir.path().join("no-such-devin")),
        crew.clone(),
        fixture.assistant_config(),
    )
    .await;
    let Err(error) = result else {
        panic!("a missing agent must not start the assistant");
    };
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::NotInstalled { .. })
        ),
        "{error}"
    );
    let reason = crewdeck_assistant::could_not_start(&error);
    assert!(reason.contains("devin is not installed"), "{reason}");
    assert!(reason.contains("Install devin"), "{reason}");
    assert!(reason.contains("Check again in Settings"), "{reason}");
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_dies_and_is_then_missing_turns_the_message_into_an_install_note() {
    let fixture = Fixture::new(&json!([dying_turn()]), &json!([])).await;
    let agent = fixture
        .dir
        .path()
        .join(format!("devin-copy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_agent_path(), &agent).expect("copy fake agent");
    let crew = fixture.supervisor();
    let mut config = fixture.assistant_config();
    config.restart_delay = Duration::from_secs(2);
    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime_at(&agent),
        crew.clone(),
        config,
    )
    .await
    .expect("start assistant");
    let mut events = assistant.subscribe();
    assert!(!assistant.is_down());
    fixture.post_user("fix the login page").await;

    tokio::time::timeout(WAIT, async {
        while !matches!(
            events.recv().await.expect("assistant events"),
            AssistantEvent::Restarting { .. }
        ) {}
    })
    .await
    .expect("timed out waiting for the restart");
    crate::support::wait_until(|| std::fs::remove_file(&agent).is_ok()).await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    assert!(
        notes[0].body_html.contains("devin is not installed"),
        "{}",
        notes[0].body_html
    );
    assert!(
        notes[0].body_html.contains("Check again in Settings"),
        "{}",
        notes[0].body_html
    );
    assert!(assistant.is_down());
    let error = assistant
        .shutdown()
        .await
        .expect_err("the seat stopped for the missing agent");
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::NotInstalled { .. })
        ),
        "{error}"
    );
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unavailable_assistant_turns_each_message_into_a_note_card() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let crew = fixture.supervisor();
    let assistant = Assistant::unavailable(
        Arc::clone(&fixture.store),
        "The assistant could not start: devin sign-in required".to_owned(),
    );
    fixture.post_user("fix the login page").await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "fix the login page");
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    assert!(
        notes[0].body_html.contains("devin sign-in required"),
        "{}",
        notes[0].body_html
    );
    assistant
        .shutdown()
        .await
        .expect("unavailable assistant shutdown");
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_that_fails_after_starting_work_is_not_retried_and_leaves_one_note() {
    let failing_after_work = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Fix the login page",
                "brief":"make login work"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"fix the login page"
            }}
        ],
        "error":{"code":-32603,"message":"model overloaded"}
    });
    let fixture = Fixture::new(
        &json!([failing_after_work, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    let mut events = assistant.subscribe();
    fixture.post_user("fix the login page please").await;

    let (error, retry_at_ms) = next_failure(&mut events).await;
    assert!(error.contains("model overloaded"), "{error}");
    assert_eq!(retry_at_ms, None);
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Fix the login page");
    assert_eq!(fixture.sessions(tasks[0].id).len(), 1);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, INTERRUPTED_CARD_TITLE);
    assert!(matches!(notes[0].shape, CardShape::Note));
    assert!(notes[0].body_html.contains("model overloaded"));
    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        2
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_failure_on_a_turn_turns_this_and_later_messages_into_note_cards() {
    let fixture = Fixture::new(
        &json!([{"steps":[],"error":{"code":-32000,"message":"sign in to devin first"}}]),
        &json!([]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("fix the login page").await;
    fixture.wait_for_assistant_empty().await;
    fixture.post_user("add a logout button").await;
    fixture.wait_for_assistant_empty().await;

    let mut tasks = fixture.tasks();
    tasks.sort_by_key(|task| task.number);
    assert_eq!(
        tasks
            .iter()
            .map(|task| task.title.as_str())
            .collect::<Vec<_>>(),
        ["fix the login page", "add a logout button"]
    );
    for task in &tasks {
        assert_eq!(task.state, TaskState::Cancelled);
        let notes = cards(&fixture, task);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
        assert!(
            notes[0].body_html.contains("sign in to devin first"),
            "{}",
            notes[0].body_html
        );
    }
    let error = assistant
        .shutdown()
        .await
        .expect_err("the seat stopped for sign-in");
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::SignInRequired { .. })
        ),
        "{error}"
    );
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unhandled_message_note_lands_on_the_task_already_made_from_it() {
    let fixture = Fixture::new(&json!([]), &json!([])).await;
    let crew = fixture.supervisor();
    let message = fixture.post_user("fix the login page").await;
    let (existing, _) = fixture
        .store
        .writer()
        .create_task_from_message(
            fixture.project.id,
            "Repair login",
            "make login work",
            message.id,
            None,
        )
        .await
        .expect("task from message");
    let assistant = Assistant::unavailable(
        Arc::clone(&fixture.store),
        "The assistant stopped: provider down".to_owned(),
    );
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, existing.id);
    assert_eq!(tasks[0].state, TaskState::Queued);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    assert!(notes[0].body_html.contains("provider down"));
    assistant
        .shutdown()
        .await
        .expect("unavailable assistant shutdown");
    fixture.stop_without_assistant(crew).await;
}

fn dying_turn() -> Value {
    json!({"steps":[{"type":"exit"}],"response":{"stopReason":"end_turn","usage":null}})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_dies_and_then_needs_sign_in_turns_the_message_into_a_note_card() {
    let fixture = Fixture::new(&json!([dying_turn()]), &json!([])).await;
    let (assistant, crew) = fixture.start().await;
    let mut signed_out = base_script("assistant-session", &json!([]));
    signed_out["sessionNew"]["error"] = json!({"code":-32000,"message":"sign in to devin first"});
    signed_out["sessionLoad"]["error"] = json!({"code":-32603,"message":"session storage lost"});
    fixture.replace_assistant_script(&signed_out);
    fixture.post_user("fix the login page").await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    assert!(
        notes[0].body_html.contains("sign in to devin first"),
        "{}",
        notes[0].body_html
    );
    let error = assistant
        .shutdown()
        .await
        .expect_err("the seat stopped for sign-in");
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::SignInRequired { .. })
        ),
        "{error}"
    );
    fixture.stop_without_assistant(crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_that_kills_the_agent_every_time_ends_in_a_note_card() {
    let fixture = Fixture::new(&json!([dying_turn()]), &json!([])).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("paste a huge log").await;
    fixture.wait_for_assistant_empty().await;

    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        usize::try_from(MAX_TURN_ATTEMPTS).expect("attempts")
    );
    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "paste a huge log");
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, UNHANDLED_CARD_TITLE);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_death_after_a_steer_redelivers_the_message_with_the_steer_listed() {
    let steer_then_die = json!({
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
            }},
            {"type":"exit","once":true}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            steer_then_die,
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("fix the login page please").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    fixture.wait_for_assistant_empty().await;
    let prompts = received_prompts(&lines);
    assert!(
        prompts[1].contains("steered the crewmate"),
        "{}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("use the new login API"),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("started a crewmate"), "{}", prompts[1]);
    assert!(
        prompts[1].contains("Do not repeat these actions."),
        "{}",
        prompts[1]
    );
    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(fixture.sessions(tasks[0].id).len(), 1);
    assert!(cards(&fixture, &tasks[0]).is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_steer_then_a_death_then_sign_in_leaves_one_note_on_the_steered_task() {
    let create_and_spawn = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Fix the login page",
                "brief":"make login work"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"fix the login page"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let steer_then_die = json!({
        "steps":[
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "text":"use the new login API"
            }},
            {"type":"exit"}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(
        &json!([
            create_and_spawn,
            immediate_turn(),
            steer_then_die,
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([
            immediate_turn(),
            {"steps":[{"type":"waitForCancel"}],"response":{"stopReason":"cancelled","usage":null}},
            immediate_turn()
        ]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("fix the login page").await;
    fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "spawn_crewmate").len() == 1)
        .await;
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;

    let mut signed_out = base_script("assistant-session", &json!([]));
    signed_out["sessionNew"]["error"] = json!({"code":-32000,"message":"sign in to devin first"});
    signed_out["sessionLoad"]["error"] = json!({"code":-32603,"message":"session storage lost"});
    fixture.replace_assistant_script(&signed_out);
    fixture.post_user("use the new login API").await;
    fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "steer_crewmate").len() == 1)
        .await;
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1, "{tasks:?}");
    assert_eq!(tasks[0].title, "Fix the login page");
    let notes = cards(&fixture, &tasks[0]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].title, INTERRUPTED_CARD_TITLE);
    assert!(
        notes[0].body_html.contains("sign in to devin first"),
        "{}",
        notes[0].body_html
    );
    let error = assistant
        .shutdown()
        .await
        .expect_err("the seat stopped for sign-in");
    assert!(
        matches!(
            error,
            crewdeck_assistant::Error::Agent(crewdeck_acp::Error::SignInRequired { .. })
        ),
        "{error}"
    );
    fixture.stop_without_assistant(crew).await;
}

fn empty_response_error() -> Value {
    json!({"code":-32021,"message":"The model ended its turn without a response"})
}

async fn next_turn_end(events: &mut broadcast::Receiver<AssistantEvent>) -> Result<(), String> {
    tokio::time::timeout(WAIT, async {
        loop {
            match events.recv().await.expect("assistant events") {
                AssistantEvent::TurnEnded { .. } => return Ok(()),
                AssistantEvent::TurnFailed { error, .. } => return Err(error),
                _ => continue,
            }
        }
    })
    .await
    .expect("timed out waiting for the turn to end")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_response_after_the_assistant_acted_gets_a_reply_built_from_its_actions() {
    let acted_then_empty = json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Record the checkpoint",
                "brief":"note the checkpoint"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"post_card","arguments":{
                "taskId":"{{created.task.id}}",
                "title":"Editing checkpoint recorded",
                "bodyHtml":"<p>Checkpoint noted.</p>",
                "shape":{"kind":"note"}
            }}
        ],
        "error":empty_response_error()
    });
    let fixture = Fixture::new(
        &json!([acted_then_empty, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    let mut events = assistant.subscribe();
    fixture.post_user("record the checkpoint").await;

    next_turn_end(&mut events)
        .await
        .expect("the turn ends normally");
    fixture.wait_for_assistant_empty().await;

    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    let notes = cards(&fixture, &tasks[0]);
    let titles: Vec<&str> = notes.iter().map(|card| card.title.as_str()).collect();
    assert_eq!(titles, ["Editing checkpoint recorded"]);
    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        1
    );
    let exchange = fixture
        .store
        .reader()
        .expect("reader")
        .snapshot()
        .expect("snapshot")
        .exchange
        .expect("exchange");
    assert_eq!(
        exchange.reply.as_deref(),
        Some("Created Record the checkpoint.")
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_response_before_any_action_is_still_a_failed_turn_that_is_retried() {
    let fixture = Fixture::new(
        &json!([{"steps":[],"error":empty_response_error()}, immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    let mut events = assistant.subscribe();
    fixture.post_user("please build the feature").await;

    let (error, retry_at_ms) = next_failure(&mut events).await;
    assert!(error.contains("-32021"), "{error}");
    assert_eq!(
        retry_at_ms,
        Some(TEST_START_MS + delay_ms(TURN_RETRY_DELAY))
    );
    assert_eq!(fixture.assistant_messages().len(), 1);

    fixture.clock.advance_to(retry_at_ms.expect("a retry time"));
    fixture.wait_for_assistant_empty().await;
    assert_eq!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).len(),
        2
    );
    assert!(fixture.tasks().is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_assistant_loads_its_stored_session_after_a_restart() {
    let fixture = Fixture::new(
        &json!([immediate_turn(), immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("first message").await;
    fixture.wait_for_assistant_empty().await;
    assistant.shutdown().await.expect("assistant shutdown");

    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime(),
        crew.clone(),
        fixture.assistant_config(),
    )
    .await
    .expect("restart assistant");
    fixture.post_user("second message").await;
    fixture.wait_for_assistant_empty().await;

    let lines = read_log_lines(&fixture.assistant_log);
    let news = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .count();
    assert_eq!(news, 1, "no fresh session after the restart");
    let loads: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .collect();
    assert_eq!(loads.len(), 1, "the stored session was loaded once");
    assert_eq!(
        loads[0]["message"]["params"]["sessionId"],
        json!("assistant-session")
    );
    let prompts = received_prompts(&lines);
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[0].starts_with("You are the assistant in crewdeck"),
        "{}",
        prompts[0]
    );
    assert!(
        !prompts[1].starts_with("You are the assistant in crewdeck"),
        "the resumed session must not get the preamble again: {}",
        prompts[1]
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_loaded_assistant_session_gets_the_preamble() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([immediate_turn()])).await;
    let mut script = base_script("assistant-session", &json!([immediate_turn()]));
    script["sessionLoad"]["requirePrompt"] = json!(false);
    fixture.replace_assistant_script(&script);
    let (assistant, crew) = fixture.start().await;
    assistant.shutdown().await.expect("assistant shutdown");

    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime(),
        crew.clone(),
        fixture.assistant_config(),
    )
    .await
    .expect("restart assistant");
    assert_eq!(assistant.initial_session_resumed(), Some(true));
    fixture.post_user("hello after restart").await;
    fixture.wait_for_assistant_empty().await;

    let prompts = received_prompts(&read_log_lines(&fixture.assistant_log));
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].starts_with("You are the assistant in crewdeck"),
        "{}",
        prompts[0]
    );
    assert!(prompts[0].contains("hello after restart"), "{}", prompts[0]);
    let stored = fixture
        .store
        .reader()
        .expect("reader")
        .assistant_session()
        .expect("assistant session read")
        .expect("stored assistant session");
    assert!(stored.first_prompt_done);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_assistant_whose_session_cannot_load_starts_fresh_with_a_summary() {
    let fixture = Fixture::new(
        &json!([immediate_turn(), immediate_turn()]),
        &json!([immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("first message").await;
    fixture.wait_for_assistant_empty().await;
    assistant.shutdown().await.expect("assistant shutdown");

    let writer = fixture.store.writer();
    let task = writer
        .create_task(fixture.project.id, "open task title", "brief")
        .await
        .expect("task");
    writer
        .emit_card(task.id, "open card title", "<p>body</p>", CardShape::Note)
        .await
        .expect("card");
    let mut script = base_script("assistant-session", &json!([immediate_turn()]));
    script["sessionLoad"]["error"] = json!({"code":-32603,"message":"session storage lost"});
    fixture.replace_assistant_script(&script);

    let assistant = Assistant::start(
        Arc::clone(&fixture.store),
        Arc::clone(&fixture.mcp),
        fixture.assistant_runtime(),
        crew.clone(),
        fixture.assistant_config(),
    )
    .await
    .expect("restart assistant");
    fixture.post_user("second message").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() == 2)
        .await;
    fixture.wait_for_assistant_empty().await;

    let news = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .count();
    assert_eq!(news, 2, "a fresh session replaced the lost one");
    let loads = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .count();
    assert_eq!(loads, 3, "transient load failure retries");
    let prompts = received_prompts(&lines);
    assert!(
        prompts[1].starts_with("You are the assistant in crewdeck"),
        "the fresh session gets the preamble: {}",
        prompts[1]
    );
    assert!(
        prompts[1].contains("Where things stand right now"),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("open task title"), "{}", prompts[1]);
    assert!(prompts[1].contains("open card title"), "{}", prompts[1]);
    let activity = fixture
        .store
        .reader()
        .expect("reader")
        .snapshot()
        .expect("snapshot")
        .activity;
    assert!(
        activity.iter().any(|event| {
            event.task_id.is_none()
                && matches!(
                    event.kind,
                    crewdeck_types::TaskEventKind::AssistantSessionStartedFresh
                )
        }),
        "the fresh start is recorded as durable activity"
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redelivered_message_is_marked_in_the_prompt() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([immediate_turn()])).await;
    let message = fixture.post_user("build it").await;
    fixture
        .store
        .writer()
        .start_inbox_delivery(message.id)
        .await
        .expect("first delivery attempt");
    let (assistant, crew) = fixture.start().await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !received_prompts(lines).is_empty())
        .await;
    fixture.wait_for_assistant_empty().await;
    let prompts = received_prompts(&lines);
    assert!(
        prompts[0].contains("An earlier attempt to handle this message did not finish"),
        "{}",
        prompts[0]
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_that_never_finishes_is_reported_instead_of_looped() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([immediate_turn()])).await;
    let message = fixture.post_user("build it").await;
    for _ in 0..MAX_TURN_ATTEMPTS {
        fixture
            .store
            .writer()
            .start_inbox_delivery(message.id)
            .await
            .expect("delivery attempt");
    }
    let (assistant, crew) = fixture.start().await;
    fixture.wait_for_assistant_empty().await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        received_prompts(&read_log_lines(&fixture.assistant_log)).is_empty(),
        "the poisoned message must never be prompted"
    );
    let tasks = fixture.tasks();
    assert_eq!(tasks.len(), 1);
    let notes = cards(&fixture, &tasks[0]);
    assert!(
        notes.iter().any(|card| card.title == UNHANDLED_CARD_TITLE),
        "cards: {notes:?}"
    );
    assert!(
        notes
            .iter()
            .any(|card| card.body_html.contains("never finished")),
        "cards: {notes:?}"
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_session_is_remembered_and_updated() {
    let fixture = Fixture::new(&json!([immediate_turn()]), &json!([immediate_turn()])).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("hello").await;
    fixture.wait_for_assistant_empty().await;
    let stored = fixture
        .store
        .reader()
        .expect("reader")
        .assistant_session()
        .expect("assistant session read");
    assert_eq!(
        stored.as_ref().map(|stored| stored.acp_session_id.as_str()),
        Some("assistant-session"),
        "the assistant acp session id is stored"
    );
    assert!(
        stored.is_some_and(|stored| stored.first_prompt_done),
        "the completed first turn is durable"
    );
    fixture.stop(assistant, crew).await;
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_acp::{AcpRuntime, AgentProfile, Launch};
use crewdeck_app::{
    AppState, answer_card, demo_arrival, demo_first_mate, snapshot, start_first_mate, submit_text,
};
use crewdeck_types::{
    AnswerCard, Card, CardShape, InboxMessage, InboxMessageBody, InboxRecipient, ProjectId,
    SessionState, SubmitText, Task, TaskEventKind, TaskId, TaskState,
};
use tempfile::TempDir;

struct Fixture {
    state: AppState,
    arrival_task: TaskId,
    _dir: TempDir,
}

impl std::ops::Deref for Fixture {
    type Target = AppState;

    fn deref(&self) -> &AppState {
        &self.state
    }
}

async fn seeded() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (state, arrival_task) = AppState::demo(&dir.path().join("demo")).await.unwrap();
    Fixture {
        state,
        arrival_task,
        _dir: dir,
    }
}

#[tokio::test]
async fn demo_seed_builds_the_expected_fleet() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.projects[0].name, "crewdeck");
    let count = |wanted: TaskState| {
        snap.tasks
            .iter()
            .filter(|task| task.state == wanted)
            .count()
    };
    assert_eq!(count(TaskState::Waiting), 2);
    assert_eq!(count(TaskState::Running), 3);
    assert_eq!(count(TaskState::Queued), 2);
    assert_eq!(count(TaskState::Done), 1);
    assert_eq!(snap.open_cards.len(), 2);
    let first = &snap.open_cards[0];
    assert_eq!(first.title, "Merge the message inbox?");
    let CardShape::Decision { options, .. } = &first.shape else {
        panic!("first card must be a decision");
    };
    assert_eq!(
        options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["merge", "show-pr", "not-now"]
    );
    assert!(options[0].recommended);
    assert!(!options[1].recommended);
    assert!(!options[2].recommended);
    assert!(!snap.activity.is_empty());
    assert!(matches!(snap.open_cards[1].shape, CardShape::Note));
}

#[tokio::test]
async fn demo_arrival_moves_a_running_task_to_waiting_with_a_new_card() {
    let state = seeded().await;
    let before = snapshot(&state).await.unwrap();
    demo_arrival(&state.store, state.arrival_task)
        .await
        .unwrap();
    let after = snapshot(&state).await.unwrap();
    let count = |snap: &crewdeck_types::Snapshot, wanted: TaskState| {
        snap.tasks
            .iter()
            .filter(|task| task.state == wanted)
            .count()
    };
    assert_eq!(
        count(&after, TaskState::Running),
        count(&before, TaskState::Running) - 1
    );
    assert_eq!(
        count(&after, TaskState::Waiting),
        count(&before, TaskState::Waiting) + 1
    );
    assert_eq!(after.open_cards.len(), before.open_cards.len() + 1);
    let arrived = after.open_cards.last().unwrap();
    assert_eq!(arrived.title, "Show counts in the project switcher?");
    let CardShape::Decision { options, .. } = &arrived.shape else {
        panic!("arrival card must be a decision");
    };
    assert!(options[0].recommended);
    assert!(after.last_seq > before.last_seq);
}

#[tokio::test]
async fn submit_text_posts_a_trimmed_user_message_to_the_first_mate_without_a_task() {
    let state = seeded().await;
    let before = snapshot(&state).await.unwrap();
    let project = before.projects[0].id;

    let (message, last_seq) = submit_text(
        &state,
        SubmitText {
            project_id: project,
            text: "  please fix the build\nwith care  ".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(message.recipient, InboxRecipient::FirstMate);
    let InboxMessageBody::UserMessage { project_id, text } = message.body else {
        panic!("submit_text must post a user message");
    };
    assert_eq!(project_id, project);
    assert_eq!(text, "please fix the build\nwith care");
    let pending = state
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::FirstMate)
        .unwrap();
    assert!(pending.iter().any(|pending| pending.id == message.id));
    let after = snapshot(&state).await.unwrap();
    assert_eq!(after.tasks.len(), before.tasks.len());
    assert_eq!(last_seq, before.last_seq);
}

#[tokio::test]
async fn submit_text_refuses_empty_text() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let err = submit_text(
        &state,
        SubmitText {
            project_id: snap.projects[0].id,
            text: "   \n  ".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("empty"), "{}", err.message);
}

#[tokio::test]
async fn submit_text_refuses_an_unknown_project() {
    let state = seeded().await;
    let err = submit_text(
        &state,
        SubmitText {
            project_id: ProjectId::new(),
            text: "hello".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("not found"), "{}", err.message);
}

#[tokio::test]
async fn answer_card_handles_decisions_and_notes() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let decision = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Decision { .. }))
        .unwrap()
        .clone();
    let note = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Note))
        .unwrap()
        .clone();

    let err = answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("option"), "{}", err.message);

    let (answered, _) = answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
            option_id: Some("merge".to_owned()),
            note: Some("go".to_owned()),
        },
    )
    .await
    .unwrap();
    assert!(answered.resolved_at_ms.is_some());
    let CardShape::Decision { answer, .. } = &answered.shape else {
        panic!("still a decision");
    };
    assert_eq!(answer.as_deref(), Some("merge"));

    let err = answer_card(
        &state,
        AnswerCard {
            card_id: note.id,
            option_id: Some("merge".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("no option"), "{}", err.message);

    let (acknowledged, _) = answer_card(
        &state,
        AnswerCard {
            card_id: note.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    assert!(acknowledged.resolved_at_ms.is_some());

    let after = snapshot(&state).await.unwrap();
    assert!(after.open_cards.is_empty());
    assert!(
        after
            .tasks
            .iter()
            .all(|task| task.state != TaskState::Waiting)
    );
    assert!(after.activity.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::DecisionAnswered { card_id, label, .. }
            if *card_id == decision.id && label == "Merge"
    )));
}

#[tokio::test]
async fn demo_arrival_lands_on_the_switcher_task_after_an_answer() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let decision = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Decision { .. }))
        .unwrap()
        .clone();
    answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
            option_id: Some("merge".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap();

    demo_arrival(&state.store, state.arrival_task)
        .await
        .unwrap();

    let after = snapshot(&state).await.unwrap();
    let arrived = after
        .open_cards
        .iter()
        .find(|card| card.title == "Show counts in the project switcher?")
        .unwrap();
    let task = after
        .tasks
        .iter()
        .find(|task| task.id == arrived.task_id)
        .unwrap();
    assert_eq!(task.title, "Add the project switcher");
    assert_eq!(task.state, TaskState::Waiting);
    let answered = after
        .tasks
        .iter()
        .find(|task| task.id == decision.task_id)
        .unwrap();
    assert_eq!(answered.state, TaskState::Running);
}

#[tokio::test]
async fn a_second_demo_start_begins_from_a_fresh_seeded_store() {
    let dir = tempfile::tempdir().unwrap();
    let demo_dir = dir.path().join("demo");
    let (state, _) = AppState::demo(&demo_dir).await.unwrap();
    let fresh = snapshot(&state).await.unwrap();
    let project_id = fresh.projects[0].id;
    submit_text(
        &state,
        SubmitText {
            project_id,
            text: "left over from the last run".to_owned(),
        },
    )
    .await
    .unwrap();
    answer_card(
        &state,
        AnswerCard {
            card_id: fresh.open_cards[1].id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    std::fs::write(demo_dir.join("stray.txt"), "stray").unwrap();
    state.store.close().await;
    drop(state);

    let (again, _) = AppState::demo(&demo_dir).await.unwrap();
    let reseeded = snapshot(&again).await.unwrap();
    assert_eq!(reseeded.projects.len(), 1);
    assert_eq!(reseeded.tasks.len(), fresh.tasks.len());
    assert_eq!(reseeded.open_cards.len(), fresh.open_cards.len());
    assert_eq!(reseeded.last_seq, fresh.last_seq);
    assert!(
        reseeded
            .tasks
            .iter()
            .all(|task| task.title != "left over from the last run")
    );
    assert!(!demo_dir.join("stray.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_reaches_a_first_mate_that_could_not_start_and_comes_back_as_a_note_card() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.path().join("no-such-agent"));
    let seat = start_first_mate(
        Arc::clone(&state.store),
        &dir.path().join("data"),
        AcpRuntime::new(missing.clone()),
        AcpRuntime::new(missing),
    )
    .await;

    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "fix the login page".to_owned(),
        },
    )
    .await
    .unwrap();
    let snap = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let snap = snapshot(&state).await.unwrap();
            if !snap.open_cards.is_empty() {
                return snap;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(snap.open_cards.len(), 1);
    let card = &snap.open_cards[0];
    assert_eq!(card.title, crewdeck_mate::UNHANDLED_CARD_TITLE);
    assert!(matches!(card.shape, CardShape::Note));
    assert!(
        card.body_html.contains("The first mate could not start"),
        "{}",
        card.body_html
    );
    assert!(
        card.body_html.contains("devin is not installed"),
        "{}",
        card.body_html
    );
    assert!(
        card.body_html.contains("Check again in Settings"),
        "{}",
        card.body_html
    );
    assert!(seat.is_down());
    let task = snap
        .tasks
        .iter()
        .find(|task| task.id == card.task_id)
        .unwrap();
    assert_eq!(task.title, "fix the login page");
    assert_eq!(task.state, TaskState::Cancelled);
    assert!(
        state
            .store
            .reader()
            .unwrap()
            .unacknowledged_inbox_messages(&InboxRecipient::FirstMate)
            .unwrap()
            .is_empty()
    );
    seat.shutdown().await;
    state.store.close().await;
}

fn fake_agent_path() -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let exe_dir = exe.parent().unwrap();
    let profile_dir = if exe_dir.file_name().is_some_and(|name| name == "deps") {
        exe_dir.parent().unwrap()
    } else if exe_dir.file_name().is_some_and(|name| name == "out") {
        exe_dir.ancestors().nth(4).unwrap()
    } else {
        exe_dir.parent().and_then(std::path::Path::parent).unwrap()
    };
    let binary = profile_dir.join(format!(
        "crewdeck-fake-acp-agent{}",
        std::env::consts::EXE_SUFFIX
    ));
    if !binary.exists() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap();
        let mut args = vec![
            "build",
            "--locked",
            "-p",
            "crewdeck-acp",
            "--bin",
            "crewdeck-fake-acp-agent",
        ];
        let profile = profile_dir
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        if profile != "debug" {
            args.push("--profile");
            args.push(&profile);
        }
        let status = std::process::Command::new(
            std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()),
        )
        .current_dir(workspace)
        .args(&args)
        .status()
        .unwrap();
        assert!(status.success(), "fake agent build failed");
    }
    binary
}

fn fake_devin(dir: &std::path::Path) -> (AcpRuntime, std::path::PathBuf) {
    scripted_agent(
        &fake_agent_path(),
        dir,
        "mate-session",
        &serde_json::json!([immediate_turn()]),
    )
}

fn immediate_turn() -> serde_json::Value {
    serde_json::json!({"steps":[],"response":{"stopReason":"end_turn","usage":null}})
}

fn scripted_agent(
    program: &std::path::Path,
    dir: &std::path::Path,
    session_id: &str,
    turns: &serde_json::Value,
) -> (AcpRuntime, std::path::PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    let script = dir.join("script.json");
    let log = dir.join("agent.jsonl");
    std::fs::write(
        &script,
        serde_json::json!({
            "initialize": {
                "loadSession": true,
                "close": true,
                "authMethods": [],
                "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
            },
            "sessionNew": {"sessionId":session_id},
            "sessionLoad": {"requirePrompt": true},
            "turns": turns
        })
        .to_string(),
    )
    .unwrap();
    let mut profile = AgentProfile::devin();
    profile.launch = Launch::new(program);
    let runtime = AcpRuntime::new(profile)
        .env(
            "CREWDECK_FAKE_ACP_SCRIPT",
            script.to_string_lossy().into_owned(),
        )
        .env("CREWDECK_FAKE_ACP_LOG", log.to_string_lossy().into_owned());
    (runtime, log)
}

fn git(repo: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(repo: &std::path::Path) {
    std::fs::create_dir_all(repo).unwrap();
    git(repo, &["init", "-b", "main"]);
    git(repo, &["config", "user.email", "crewdeck@example.test"]);
    git(repo, &["config", "user.name", "crewdeck"]);
    std::fs::write(repo.join("README.md"), "demo\n").unwrap();
    git(repo, &["add", "README.md"]);
    git(repo, &["commit", "-m", "initial"]);
}

fn prompts(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/prompt")
        .filter_map(|line| {
            line["message"]["params"]["prompt"][0]["text"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

async fn wait_for(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !check() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

struct DownSeat {
    dir: TempDir,
    state: AppState,
    seat: crewdeck_app::MateSeat,
    task: Task,
    permission: Card,
    crew_log: std::path::PathBuf,
}

async fn down_seat_with_a_live_crewmate() -> DownSeat {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .store
        .writer()
        .create_project("demo", repo.to_string_lossy().into_owned())
        .await
        .unwrap();
    let agent = dir
        .path()
        .join(format!("devin-copy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_agent_path(), &agent).unwrap();
    let (dying_mate, _) = scripted_agent(
        &agent,
        &dir.path().join("mate-1"),
        "mate-session",
        &serde_json::json!([{
            "steps":[
                {"type":"mcpCall","tool":"create_task","arguments":{
                    "title":"Build the feature",
                    "brief":"build it well"
                },"saveAs":"created"},
                {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                    "taskId":"{{created.task.id}}",
                    "prompt":"implement the feature"
                }},
                {"type":"exit"}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
    );
    let (crew_runtime, crew_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("crew"),
        "crew-session",
        &serde_json::json!([{
            "steps":[
                {
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "title":"touch gate.txt",
                        "kind":"execute",
                        "status":"pending"
                    },
                    "options":[
                        {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
                        {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
                    ]
                },
                {"type":"mcpCall","tool":"report_status","arguments":{
                    "state":"running",
                    "reason":"work complete"
                }}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }]),
    );
    let seat = start_first_mate(
        Arc::clone(&state.store),
        &dir.path().join("data"),
        dying_mate,
        crew_runtime,
    )
    .await;
    assert!(!seat.is_down());
    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "please build the feature".to_owned(),
        },
    )
    .await
    .unwrap();
    wait_for(|| std::fs::remove_file(&agent).is_ok()).await;
    wait_for(|| seat.is_down()).await;
    let reader = state.store.reader().unwrap();
    let task = reader
        .tasks(project.id)
        .unwrap()
        .into_iter()
        .find(|task| task.title == "Build the feature")
        .unwrap();
    wait_for(|| !reader.open_decisions(task.id).unwrap().is_empty()).await;
    let permission = reader.open_decisions(task.id).unwrap().remove(0);
    DownSeat {
        dir,
        state,
        seat,
        task,
        permission,
        crew_log,
    }
}

fn first_mate_inbox(state: &AppState) -> Vec<InboxMessage> {
    state
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::FirstMate)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_again_keeps_a_live_crewmate_that_then_reports_to_the_new_first_mate() {
    let DownSeat {
        dir,
        state,
        seat,
        task,
        permission,
        crew_log,
    } = down_seat_with_a_live_crewmate().await;
    let reader = state.store.reader().unwrap();

    let (new_mate, new_mate_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("mate-2"),
        "mate-session-2",
        &serde_json::Value::Array(vec![immediate_turn(); 8]),
    );
    let (unused_crew, _) = fake_devin(&dir.path().join("unused-crew"));
    let seat = seat
        .retry_if_down(Arc::clone(&state.store), new_mate, unused_crew)
        .await;
    assert!(!seat.is_down());
    let sessions = reader.sessions(task.id).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );

    answer_card(
        &state,
        AnswerCard {
            card_id: permission.id,
            option_id: Some("allow".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap();
    wait_for(|| {
        prompts(&new_mate_log)
            .iter()
            .any(|prompt| prompt.contains("work complete"))
    })
    .await;
    let crew_lines = std::fs::read_to_string(&crew_log).unwrap();
    assert!(crew_lines.contains("\"allow_once\""), "{crew_lines}");
    seat.shutdown().await;
    state.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crew_reports_sent_while_the_first_mate_is_down_reach_the_next_first_mate() {
    let DownSeat {
        dir,
        state,
        seat,
        task,
        permission,
        crew_log,
    } = down_seat_with_a_live_crewmate().await;
    answer_card(
        &state,
        AnswerCard {
            card_id: permission.id,
            option_id: Some("allow".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap();
    wait_for(|| {
        first_mate_inbox(&state)
            .iter()
            .any(|message| matches!(message.body, InboxMessageBody::CrewReport { .. }))
    })
    .await;
    let crew_lines = std::fs::read_to_string(&crew_log).unwrap();
    assert!(crew_lines.contains("\"turnEnd\""), "{crew_lines}");
    let pending = first_mate_inbox(&state);
    assert!(
        pending
            .iter()
            .any(|message| matches!(message.body, InboxMessageBody::StatusReported { .. })),
        "{pending:?}"
    );
    assert!(
        matches!(
            pending.last().unwrap().body,
            InboxMessageBody::CrewReport { .. }
        ),
        "{pending:?}"
    );
    let reader = state.store.reader().unwrap();
    assert!(
        reader
            .cards(task.id)
            .unwrap()
            .iter()
            .all(|card| card.title != crewdeck_mate::UNHANDLED_CARD_TITLE),
        "{:?}",
        reader.cards(task.id).unwrap()
    );

    let mut turns = vec![immediate_turn(); pending.len() - 1];
    turns.push(serde_json::json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":task.id,
                "outcome":"done",
                "reason":"the work is finished"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    }));
    turns.extend(vec![immediate_turn(); 4]);
    let (new_mate, new_mate_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("mate-2"),
        "mate-session-2",
        &serde_json::Value::Array(turns),
    );
    let (unused_crew, _) = fake_devin(&dir.path().join("unused-crew"));
    let seat = seat
        .retry_if_down(Arc::clone(&state.store), new_mate, unused_crew)
        .await;
    assert!(!seat.is_down());
    wait_for(|| reader.task(task.id).unwrap().unwrap().state == TaskState::Done).await;
    wait_for(|| first_mate_inbox(&state).is_empty()).await;
    let received = prompts(&new_mate_log);
    assert!(received.len() >= pending.len(), "{received:?}");
    assert!(
        received
            .iter()
            .any(|prompt| prompt.contains("work complete")),
        "{received:?}"
    );
    seat.shutdown().await;
    state.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_again_restarts_a_first_mate_that_was_down_once_its_agent_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let data = dir.path().join("data");
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.path().join("no-such-agent"));
    let seat = start_first_mate(
        Arc::clone(&state.store),
        &data,
        AcpRuntime::new(missing.clone()),
        AcpRuntime::new(missing.clone()),
    )
    .await;
    assert!(seat.is_down());
    let seat = seat
        .retry_if_down(
            Arc::clone(&state.store),
            AcpRuntime::new(missing.clone()),
            AcpRuntime::new(missing),
        )
        .await;
    assert!(seat.is_down());

    let (mate_runtime, log) = fake_devin(dir.path());
    let (crew_runtime, _) = fake_devin(&dir.path().join("crew"));
    let seat = seat
        .retry_if_down(Arc::clone(&state.store), mate_runtime, crew_runtime)
        .await;
    assert!(!seat.is_down());
    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "fix the login page".to_owned(),
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let pending = state
                .store
                .reader()
                .unwrap()
                .unacknowledged_inbox_messages(&InboxRecipient::FirstMate)
                .unwrap();
            if pending.is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let prompted = std::fs::read_to_string(&log).unwrap();
    assert!(prompted.contains("fix the login page"), "{prompted}");
    let snap = snapshot(&state).await.unwrap();
    assert!(snap.open_cards.is_empty(), "{:?}", snap.open_cards);
    assert!(snap.tasks.is_empty(), "{:?}", snap.tasks);
    seat.shutdown().await;
    state.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn demo_input_comes_back_as_a_note_card_that_says_no_first_mate_runs() {
    let state = seeded().await;
    let seat = demo_first_mate(Arc::clone(&state.store));
    let before = snapshot(&state).await.unwrap();
    let project_id = before.projects[0].id;

    let (message, _) = submit_text(
        &state,
        SubmitText {
            project_id,
            text: "fix the build".to_owned(),
        },
    )
    .await
    .unwrap();
    let snap = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let snap = snapshot(&state).await.unwrap();
            if snap.open_cards.len() > before.open_cards.len() {
                return snap;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();

    assert_eq!(snap.open_cards.len(), before.open_cards.len() + 1);
    let card = snap
        .open_cards
        .iter()
        .find(|card| card.title == crewdeck_mate::UNHANDLED_CARD_TITLE)
        .unwrap();
    assert!(matches!(card.shape, CardShape::Note));
    assert!(
        card.body_html
            .contains("Demo mode has no first mate running."),
        "{}",
        card.body_html
    );
    let task = snap
        .tasks
        .iter()
        .find(|task| task.id == card.task_id)
        .unwrap();
    assert_eq!(task.title, "fix the build");
    assert_eq!(task.state, TaskState::Cancelled);
    assert_eq!(
        state
            .store
            .reader()
            .unwrap()
            .tasks_from_message(message.id)
            .unwrap()
            .len(),
        1
    );
    assert!(
        state
            .store
            .reader()
            .unwrap()
            .unacknowledged_inbox_messages(&InboxRecipient::FirstMate)
            .unwrap()
            .is_empty()
    );
    seat.shutdown().await;
    state.store.close().await;
}

#[test]
fn the_tauri_identifier_matches_the_core_data_folder_identifier() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"),
    )
    .unwrap();
    let config: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        config["identifier"].as_str().unwrap(),
        crewdeck_core::APP_IDENTIFIER
    );
}

#[test]
fn the_app_data_folder_lock_refuses_a_second_app_and_any_other_core() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let lock = crewdeck_app::lock_data_folder(&data).unwrap();

    let second = crewdeck_app::lock_data_folder(&data).err().unwrap();

    assert!(
        second
            .to_string()
            .contains("crewdeck is already running on this data folder"),
        "{second}"
    );
    assert!(matches!(
        crewdeck_core::DataDirLock::acquire(&data),
        Err(crewdeck_core::Error::Busy(_))
    ));
    drop(lock);
    assert!(crewdeck_app::lock_data_folder(&data).is_ok());
}

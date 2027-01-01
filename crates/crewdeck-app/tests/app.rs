#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_acp::{AcpRuntime, AgentProfile, Launch};
use crewdeck_app::{AppState, StartupAttempt, attempt_startup, start_assistant};
use crewdeck_core::{CrewRuntime, CrewRuntimes};
use crewdeck_store::{LocalMergeCardDetails, NewAgentSession};
use crewdeck_types::{
    AgentKind, AgentSessionId, AnswerCard, Card, CardId, CardPurpose, CardShape, Conversation,
    CoreCommand, DecisionOption, InboxMessage, InboxMessageBody, InboxRecipient, MoveView,
    ProjectId, SessionRole, SessionState, Snapshot, SteerTask, SubmitText, Task, TaskEventKind,
    TaskId, TaskRecord, TaskState,
};
use tempfile::TempDir;

#[path = "support/fake_agent.rs"]
mod fake_agent;

use fake_agent::fake_agent_path;

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    answer_card(input: AnswerCard) -> Card(Card) = CoreCommand::AnswerCard(input);
    conversation() -> Conversation(Conversation) = CoreCommand::Conversation;
    snapshot() -> Snapshot(Snapshot) = CoreCommand::Snapshot;
    steer_task(input: SteerTask) -> Message(InboxMessage) = CoreCommand::SteerTask(input);
    submit_text(input: SubmitText) -> Message(InboxMessage) = CoreCommand::SubmitText(input);
    task_record(task_id: TaskId) -> TaskRecord(TaskRecord) = CoreCommand::TaskRecord { task_id };
}

const WAIT: std::time::Duration = std::time::Duration::from_secs(60);

struct Fixture {
    state: AppState,
    project: ProjectId,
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
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(crewdeck_core::MemorySecretStore::default()),
        std::collections::HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let writer = state.core.store.writer();
    let project = writer
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    Fixture {
        state,
        project: project.id,
        _dir: dir,
    }
}

async fn running_task_with_card(fixture: &Fixture, title: &str, shape: CardShape) -> (Task, Card) {
    let writer = fixture.state.core.store.writer();
    let task = writer
        .create_task(fixture.project, title, "brief")
        .await
        .unwrap();
    writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();
    let card = writer
        .emit_card(task.id, title, "<p>body</p>", shape)
        .await
        .unwrap();
    (task, card)
}

fn single_crew_runtime(runtime: AcpRuntime) -> CrewRuntimes<AcpRuntime> {
    CrewRuntimes::new([CrewRuntime {
        runtime,
        builder_model: Some("swe-2".to_owned()),
    }])
}

fn decision_shape(ids: &[&str]) -> CardShape {
    CardShape::Decision {
        options: ids
            .iter()
            .map(|id| DecisionOption {
                id: (*id).to_owned(),
                label: format!("Option {id}"),
                recommended: false,
            })
            .collect(),
        answer: None,
        expired_at_ms: None,
    }
}

#[tokio::test]
async fn submit_text_posts_a_trimmed_user_message_to_the_assistant_without_a_task() {
    let state = seeded().await;
    let before = snapshot(&state).await.unwrap();
    let project = before.projects[0].id;

    let message = submit_text(
        &state,
        SubmitText {
            project_id: project,
            text: "  please fix the build\nwith care  ".to_owned(),
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(message.recipient, InboxRecipient::Assistant);
    let InboxMessageBody::UserMessage {
        project_id, text, ..
    } = message.body
    else {
        panic!("submit_text must post a user message");
    };
    assert_eq!(project_id, project);
    assert_eq!(text, "please fix the build\nwith care");
    let pending = state
        .core
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert!(pending.iter().any(|pending| pending.id == message.id));
    let after = snapshot(&state).await.unwrap();
    assert_eq!(after.tasks.len(), before.tasks.len());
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
            attachments: Vec::new(),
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
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("not found"), "{}", err.message);
}

#[tokio::test]
async fn answer_card_handles_decisions_and_notes() {
    let fixture = seeded().await;
    let state = &fixture.state;
    let (decision_task, decision_card) = running_task_with_card(
        &fixture,
        "Merge the inbox?",
        decision_shape(&["merge", "not-now"]),
    )
    .await;
    let (note_task, note_card) =
        running_task_with_card(&fixture, "Checks passed", CardShape::Note).await;
    let state_of = |snap: &Snapshot, task: &Task| {
        snap.tasks
            .iter()
            .find(|candidate| candidate.id == task.id)
            .map(|candidate| candidate.state)
    };
    let before = snapshot(state).await.unwrap();
    assert_eq!(state_of(&before, &decision_task), Some(TaskState::Waiting));
    assert_eq!(state_of(&before, &note_task), Some(TaskState::Running));

    let err = answer_card(
        state,
        AnswerCard {
            card_id: decision_card.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("option"), "{}", err.message);

    let answered = answer_card(
        state,
        AnswerCard {
            card_id: decision_card.id,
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
        state,
        AnswerCard {
            card_id: note_card.id,
            option_id: Some("merge".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("no option"), "{}", err.message);

    let acknowledged = answer_card(
        state,
        AnswerCard {
            card_id: note_card.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    assert!(acknowledged.resolved_at_ms.is_some());

    let after = snapshot(state).await.unwrap();
    assert!(after.open_cards.is_empty());
    assert_eq!(state_of(&after, &decision_task), Some(TaskState::Running));
    assert_eq!(state_of(&after, &note_task), Some(TaskState::Running));
    assert!(after.activity.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::DecisionAnswered { card_id, .. }
            if *card_id == decision_card.id
    )));
}

async fn builder(fixture: &Fixture, task: &Task, acp: &str) -> crewdeck_types::AgentSession {
    fixture
        .state
        .core
        .store
        .writer()
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: acp.to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn task_record_reads_one_task_and_refuses_an_unknown_one() {
    let fixture = seeded().await;
    let (task, card) = running_task_with_card(&fixture, "Record me", CardShape::Note).await;
    let session = builder(&fixture, &task, "record-session").await;

    let record = task_record(&fixture, task.id).await.unwrap();
    assert_eq!(record.task.id, task.id);
    assert_eq!(record.cards, vec![card]);
    assert_eq!(record.sessions, vec![session]);
    assert!(
        record
            .events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::Created { .. }))
    );
    assert_eq!(record.messages.len(), 1);

    let unknown = TaskId::new();
    let error = task_record(&fixture, unknown).await.unwrap_err();
    assert_eq!(error.message, format!("task {unknown} not found"));
}

#[tokio::test]
async fn steer_task_sends_trimmed_text_to_the_latest_open_worker() {
    let fixture = seeded().await;
    let (task, _) = running_task_with_card(&fixture, "Steer me", decision_shape(&["a", "b"])).await;
    let first = builder(&fixture, &task, "first-session").await;
    let writer = fixture.state.core.store.writer();
    writer
        .set_session_state(first.id, SessionState::Closed, None)
        .await
        .unwrap();
    let second = builder(&fixture, &task, "second-session").await;

    let message = steer_task(
        &fixture,
        SteerTask {
            task_id: task.id,
            text: "  try the other approach  ".to_owned(),
        },
    )
    .await
    .unwrap();

    assert_eq!(
        message.recipient,
        InboxRecipient::CrewSession {
            session_id: second.id
        }
    );
    assert_eq!(
        message.body,
        InboxMessageBody::UserText {
            text: "try the other approach".to_owned(),
            attachments: Vec::new(),
        }
    );
}

#[tokio::test]
async fn steer_task_refuses_empty_text_and_tasks_without_a_worker() {
    let fixture = seeded().await;
    let (task, _) = running_task_with_card(&fixture, "No worker", CardShape::Note).await;

    let empty = steer_task(
        &fixture,
        SteerTask {
            task_id: task.id,
            text: "   ".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(empty.message, "text must not be empty");

    let missing = steer_task(
        &fixture,
        SteerTask {
            task_id: task.id,
            text: "hello".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        missing.message,
        format!("task {} has no worker to steer", task.id)
    );

    let session = builder(&fixture, &task, "closed-session").await;
    fixture
        .state
        .core
        .store
        .writer()
        .set_session_state(session.id, SessionState::Closed, None)
        .await
        .unwrap();
    let closed = steer_task(
        &fixture,
        SteerTask {
            task_id: task.id,
            text: "hello".to_owned(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        closed.message,
        format!("task {} has no worker to steer", task.id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_reaches_an_assistant_that_could_not_start_and_comes_back_as_a_note_card() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .core
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.path().join("no-such-agent"));
    let seat = start_assistant(
        Arc::clone(&state.core.store),
        &dir.path().join("data"),
        AcpRuntime::new(missing.clone()),
        single_crew_runtime(AcpRuntime::new(missing)),
    )
    .await;

    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "fix the login page".to_owned(),
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap();
    let snap = tokio::time::timeout(WAIT, async {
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
    assert_eq!(card.title, crewdeck_assistant::UNHANDLED_CARD_TITLE);
    assert!(matches!(card.shape, CardShape::Note));
    assert!(
        card.body_html.contains("The assistant could not start"),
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
    tokio::time::timeout(WAIT, async {
        loop {
            if state
                .core
                .store
                .reader()
                .unwrap()
                .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
                .unwrap()
                .is_empty()
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    seat.shutdown().await;
    state.core.store.close().await;
}

fn fake_devin(dir: &std::path::Path) -> (AcpRuntime, std::path::PathBuf) {
    scripted_agent(
        &fake_agent_path(),
        dir,
        "assistant-session",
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
    git(repo, &["config", "core.autocrlf", "false"]);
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
    tokio::time::timeout(WAIT, async {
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
    seat: crewdeck_app::AssistantSeat,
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
        .core
        .store
        .writer()
        .create_project("demo", repo.to_string_lossy().into_owned())
        .await
        .unwrap();
    let agent = dir
        .path()
        .join(format!("devin-copy{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_agent_path(), &agent).unwrap();
    let (dying_assistant, _) = scripted_agent(
        &agent,
        &dir.path().join("assistant-1"),
        "assistant-session",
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
    let seat = start_assistant(
        Arc::clone(&state.core.store),
        &dir.path().join("data"),
        dying_assistant,
        single_crew_runtime(crew_runtime),
    )
    .await;
    assert!(!seat.is_down());
    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "please build the feature".to_owned(),
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap();
    wait_for(|| std::fs::remove_file(&agent).is_ok()).await;
    wait_for(|| seat.is_down()).await;
    let reader = state.core.store.reader().unwrap();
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

#[tokio::test]
async fn snapshot_and_answer_card_cover_every_card_purpose() {
    let fixture = seeded().await;
    let state = &fixture.state;
    let writer = state.core.store.writer();
    let task = writer
        .create_task(fixture.project, "Answer every card", "brief")
        .await
        .unwrap();
    writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();

    let plain = writer
        .emit_card(
            task.id,
            "Plain decision",
            "body",
            decision_shape(&["yes", "no"]),
        )
        .await
        .unwrap();
    let permission_session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "permission-session".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let (permission, _) = writer
        .request_permission_card(
            permission_session.id,
            CardId::new(),
            "Permission request",
            "body",
            vec![
                DecisionOption {
                    id: "allow".to_owned(),
                    label: "Allow once".to_owned(),
                    recommended: false,
                },
                DecisionOption {
                    id: "reject".to_owned(),
                    label: "Reject".to_owned(),
                    recommended: false,
                },
            ],
        )
        .await
        .unwrap();
    let pull_request = writer
        .emit_pull_request_merge_card(
            task.id,
            "Merge pull request",
            "body",
            decision_shape(&["merge", "decline"]),
            crewdeck_store::PullRequestCardDetails {
                url: "https://example.test/pull/1".to_owned(),
                head: "head".to_owned(),
                base: "main".to_owned(),
                base_head: Some("base".to_owned()),
                checks: vec!["build: passed".to_owned()],
                task_head: "head".to_owned(),
                ended: None,
                need: Some(crewdeck_types::PullRequestNeed::Merge),
            },
            None,
        )
        .await
        .unwrap();
    let local = writer
        .emit_local_merge_card(
            task.id,
            "Land branch",
            "body",
            decision_shape(&["land", "discard"]),
            LocalMergeCardDetails {
                branch: "task".to_owned(),
                base: "main".to_owned(),
                base_head: "base".to_owned(),
                head: "head".to_owned(),
            },
        )
        .await
        .unwrap();
    let note = writer
        .emit_card(task.id, "A note", "body", CardShape::Note)
        .await
        .unwrap();

    let snap = snapshot(state).await.unwrap();
    for (card, purpose) in [
        (&plain, CardPurpose::Decision),
        (&permission, CardPurpose::Permission),
        (&pull_request, CardPurpose::Merge),
        (&local, CardPurpose::Merge),
        (&note, CardPurpose::Note),
    ] {
        assert_eq!(
            snap.open_cards
                .iter()
                .find(|open| open.id == card.id)
                .unwrap()
                .purpose,
            purpose
        );
    }

    for (card, option_id) in [
        (&plain, Some("yes")),
        (&permission, Some("allow")),
        (&pull_request, Some("merge")),
        (&local, Some("discard")),
    ] {
        let answered = answer_card(
            state,
            AnswerCard {
                card_id: card.id,
                option_id: option_id.map(str::to_owned),
                note: None,
            },
        )
        .await
        .unwrap();
        assert!(answered.resolved_at_ms.is_some());
    }
    let acknowledged = answer_card(
        state,
        AnswerCard {
            card_id: note.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    assert!(acknowledged.resolved_at_ms.is_some());

    let after = snapshot(state).await.unwrap();
    assert!(after.open_cards.is_empty());
    for card in [&plain, &permission, &pull_request, &local] {
        assert!(after.activity.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::DecisionAnswered { card_id, .. } if *card_id == card.id
        )));
    }
    assert!(after.activity.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::NoteAcknowledged { card_id } if *card_id == note.id
    )));
}

fn assistant_inbox(state: &AppState) -> Vec<InboxMessage> {
    state
        .core
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_again_keeps_a_live_crewmate_that_then_reports_to_the_new_assistant() {
    let DownSeat {
        dir,
        state,
        seat,
        task,
        permission,
        crew_log,
    } = down_seat_with_a_live_crewmate().await;
    let reader = state.core.store.reader().unwrap();

    let (new_assistant, new_assistant_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("assistant-2"),
        "assistant-session-2",
        &serde_json::Value::Array(vec![immediate_turn(); 8]),
    );
    let (unused_crew, _) = fake_devin(&dir.path().join("unused-crew"));
    let seat = seat
        .retry_if_down(
            Arc::clone(&state.core.store),
            new_assistant,
            single_crew_runtime(unused_crew),
        )
        .await;
    assert!(!seat.is_down());
    let sessions = reader.sessions(task.id).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].state, SessionState::Active);
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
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
        prompts(&new_assistant_log)
            .iter()
            .any(|prompt| prompt.contains("work complete"))
    })
    .await;
    assert_ne!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    let crew_lines = std::fs::read_to_string(&crew_log).unwrap();
    assert!(crew_lines.contains("\"allow_once\""), "{crew_lines}");
    seat.shutdown().await;
    state.core.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn crew_reports_sent_while_the_assistant_is_down_reach_the_next_assistant() {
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
        assistant_inbox(&state)
            .iter()
            .any(|message| matches!(message.body, InboxMessageBody::CrewReport { .. }))
    })
    .await;
    let crew_lines = std::fs::read_to_string(&crew_log).unwrap();
    assert!(crew_lines.contains("\"turnEnd\""), "{crew_lines}");
    let pending = assistant_inbox(&state);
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
    let reader = state.core.store.reader().unwrap();
    assert!(
        reader
            .cards(task.id)
            .unwrap()
            .iter()
            .all(|card| card.title != crewdeck_assistant::UNHANDLED_CARD_TITLE),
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
    let (new_assistant, new_assistant_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("assistant-2"),
        "assistant-session-2",
        &serde_json::Value::Array(turns),
    );
    let (unused_crew, _) = fake_devin(&dir.path().join("unused-crew"));
    let seat = seat
        .retry_if_down(
            Arc::clone(&state.core.store),
            new_assistant,
            single_crew_runtime(unused_crew),
        )
        .await;
    assert!(!seat.is_down());
    wait_for(|| reader.task(task.id).unwrap().unwrap().state == TaskState::Done).await;
    wait_for(|| assistant_inbox(&state).is_empty()).await;
    let received = prompts(&new_assistant_log);
    assert!(received.len() >= pending.len(), "{received:?}");
    assert!(
        received
            .iter()
            .any(|prompt| prompt.contains("work complete")),
        "{received:?}"
    );
    seat.shutdown().await;
    state.core.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_again_restarts_an_assistant_that_was_down_once_its_agent_is_installed() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .core
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let data = dir.path().join("data");
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.path().join("no-such-agent"));
    let seat = start_assistant(
        Arc::clone(&state.core.store),
        &data,
        AcpRuntime::new(missing.clone()),
        single_crew_runtime(AcpRuntime::new(missing.clone())),
    )
    .await;
    assert!(seat.is_down());
    let seat = seat
        .retry_if_down(
            Arc::clone(&state.core.store),
            AcpRuntime::new(missing.clone()),
            single_crew_runtime(AcpRuntime::new(missing)),
        )
        .await;
    assert!(seat.is_down());

    let (assistant_runtime, log) = fake_devin(dir.path());
    let (crew_runtime, _) = fake_devin(&dir.path().join("crew"));
    let seat = seat
        .retry_if_down(
            Arc::clone(&state.core.store),
            assistant_runtime,
            single_crew_runtime(crew_runtime),
        )
        .await;
    assert!(!seat.is_down());
    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "fix the login page".to_owned(),
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap();
    tokio::time::timeout(WAIT, async {
        loop {
            let pending = state
                .core
                .store
                .reader()
                .unwrap()
                .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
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
    state.core.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_message_flows_through_the_assistant_into_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    init_repo(&repo);
    let state = AppState::open(&dir.path().join("crewdeck.db")).unwrap();
    let project = state
        .core
        .store
        .writer()
        .create_project("demo", repo.to_string_lossy().into_owned())
        .await
        .unwrap();
    let (assistant_runtime, _assistant_log) = scripted_agent(
        &fake_agent_path(),
        &dir.path().join("assistant"),
        "assistant-session",
        &serde_json::json!([{
            "steps":[
                {"type":"mcpCall","tool":"create_task","arguments":{
                    "title":"Build the feature",
                    "brief":"build it well"
                },"saveAs":"created"},
                {"type":"mcpCall","tool":"post_card","arguments":{
                    "taskId":"{{created.task.id}}",
                    "title":"Which way?",
                    "bodyHtml":"<p>Pick one.</p>",
                    "shape":{"kind":"decision","options":[
                        {"id":"left","label":"Go left"},
                        {"id":"right","label":"Go right"}
                    ]}
                }},
                {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"I looked at the repo and planned the work.\n\nThe crew has it under way."}}}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }, immediate_turn(), immediate_turn()]),
    );
    let (crew_runtime, _) = fake_devin(&dir.path().join("crew"));
    let seat = start_assistant(
        Arc::clone(&state.core.store),
        &dir.path().join("data"),
        assistant_runtime,
        single_crew_runtime(crew_runtime),
    )
    .await;
    assert!(!seat.is_down());

    submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "please build the feature".to_owned(),
            attachments: Vec::new(),
        },
    )
    .await
    .unwrap();

    let deadline = std::time::Instant::now() + WAIT;
    let snap = loop {
        let snap = snapshot(&state).await.unwrap();
        let ready = snap
            .exchange
            .as_ref()
            .is_some_and(|exchange| exchange.handled_at_ms.is_some());
        if ready {
            break snap;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for the exchange"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    let task = snap
        .tasks
        .iter()
        .find(|task| task.title == "Build the feature")
        .unwrap();
    assert!(
        snap.activity
            .iter()
            .any(|event| event.task_id == Some(task.id)
                && matches!(event.kind, TaskEventKind::Created { .. })),
        "{:?}",
        snap.activity
    );
    assert!(
        snap.activity
            .iter()
            .any(|event| event.task_id == Some(task.id)
                && matches!(event.kind, TaskEventKind::CardEmitted { .. })),
        "{:?}",
        snap.activity
    );
    let card = snap
        .open_cards
        .iter()
        .find(|card| card.task_id == task.id)
        .unwrap()
        .clone();
    assert!(matches!(card.shape, CardShape::Decision { .. }));
    let exchange = snap.exchange.unwrap();
    assert_eq!(exchange.text, "please build the feature");
    assert!(exchange.handled_at_ms.is_some());
    assert_eq!(
        exchange.reply.as_deref(),
        Some("The crew has it under way.")
    );

    answer_card(
        &state,
        AnswerCard {
            card_id: card.id,
            option_id: Some("right".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap();
    let after = snapshot(&state).await.unwrap();
    assert!(
        after.activity.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::DecisionAnswered { card_id, .. } if *card_id == card.id
        )),
        "{:?}",
        after.activity
    );
    let thread = conversation(&state).await.unwrap();
    assert_eq!(thread.messages.len(), 1);
    assert_eq!(thread.messages[0].text, "please build the feature");
    assert_eq!(
        thread.messages[0].reply.as_deref(),
        Some("The crew has it under way.")
    );
    let answered = thread
        .cards
        .iter()
        .find(|thread_card| thread_card.id == card.id)
        .unwrap();
    assert!(answered.resolved_at_ms.is_some());
    assert!(matches!(
        &answered.shape,
        CardShape::Decision { answer: Some(answer), .. } if answer == "right"
    ));
    seat.shutdown().await;
    state.core.store.close().await;
}

#[test]
fn the_release_identifier_is_shared_by_tauri_and_the_core_data_folder() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"),
    )
    .unwrap();
    let config: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        config["identifier"].as_str().unwrap(),
        "io.github.mituso89.crewdeck"
    );
    assert_eq!(crewdeck_core::APP_IDENTIFIER, "io.github.mituso89.crewdeck");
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

#[test]
fn startup_attempt_reports_busy_then_ready_when_the_folder_lock_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let held = crewdeck_app::lock_data_folder(&data).unwrap();

    let busy = attempt_startup(&data).unwrap();
    assert!(matches!(
        busy,
        StartupAttempt::Busy { ref folder } if folder == &data.to_string_lossy().into_owned()
    ));

    drop(held);
    let ready = attempt_startup(&data).unwrap();
    assert!(matches!(ready, StartupAttempt::Ready(_)));
}

#[tokio::test]
async fn a_move_finds_the_task_folder_when_the_cache_folder_is_somewhere_else() {
    const ORIGIN: &str = "https://github.com/acme/demo.git";
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    let remote = dir.path().join("remote.git");
    std::fs::create_dir(&data).unwrap();
    init_repo(&repo);
    git(
        dir.path(),
        &["init", "-q", "--bare", &remote.to_string_lossy()],
    );
    git(&repo, &["remote", "add", "origin", ORIGIN]);
    let instead = format!("url.{}.insteadOf", remote.display());
    git(&repo, &["config", &instead, ORIGIN]);
    git(&repo, &["push", "-q", "origin", "main"]);
    let mut state = AppState::open_with_parts(
        &data.join("crewdeck.db"),
        Arc::new(crewdeck_core::MemorySecretStore::default()),
        std::collections::HashMap::new(),
        dir.path().join("cache"),
    )
    .unwrap();
    let core = Arc::get_mut(&mut state.core).unwrap();
    core.mover = core.mover.clone().with_gh_search_path("".into());
    let project = crewdeck_core::ensure_project(&state.core.store, &repo)
        .await
        .unwrap();
    let task = state
        .core
        .store
        .writer()
        .create_task(project.id, "Fix it", "brief")
        .await
        .unwrap();
    crewdeck_git::Git::new(repo, data.join("worktrees"))
        .create_worktree(task.id, "main")
        .await
        .unwrap();

    let view = state.core.mover.preview(task.id).await.unwrap();

    assert!(
        matches!(&view, MoveView::Ready { preview } if preview.title == "Fix it"),
        "{view:?}"
    );
}

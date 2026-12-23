#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;

use crewdeck_store::{Error, NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Card, CardId, CardShape, DecisionOption, ProjectId,
    SessionRole, SessionState, Task, TaskEventKind, TaskState, WorkerLocation,
};
use rusqlite::Connection;
use tempfile::TempDir;

const COMMAND: &str = "cargo test --locked";

fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    (dir, store)
}

async fn new_task(store: &Store, repo: &str) -> Task {
    let writer = store.writer();
    let project = writer.create_project("harbor", repo).await.unwrap();
    writer.create_task(project.id, "work", "").await.unwrap()
}

async fn session(
    store: &Store,
    task: &Task,
    agent: AgentKind,
    role: SessionRole,
    worker_location: WorkerLocation,
) -> AgentSession {
    let id = AgentSessionId::new();
    store
        .writer()
        .record_session(
            NewAgentSession {
                id,
                task_id: task.id,
                agent,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: id.to_string(),
                worktree_path: None,
                role,
                worker_location,
            },
            "work".to_owned(),
        )
        .await
        .unwrap()
}

async fn builder(store: &Store, task: &Task) -> AgentSession {
    session(
        store,
        task,
        AgentKind::Devin,
        SessionRole::Builder,
        WorkerLocation::Local,
    )
    .await
}

fn choices() -> Vec<DecisionOption> {
    [("allow", "Allow once"), ("reject", "Reject")]
        .map(|(id, label)| DecisionOption {
            id: id.to_owned(),
            label: label.to_owned(),
            recommended: false,
        })
        .to_vec()
}

async fn ask(store: &Store, session: &AgentSession, command: Option<&str>) -> Card {
    store
        .writer()
        .request_command_permission_card(
            session.id,
            CardId::new(),
            "Run a shell command",
            "<p>command</p>",
            choices(),
            command.map(str::to_owned),
        )
        .await
        .unwrap()
        .0
}

async fn allowed(store: &Store, session: &AgentSession, command: &str) -> bool {
    store
        .writer()
        .allow_remembered_command(session.id, command.to_owned())
        .await
        .unwrap()
}

fn commands(store: &Store) -> Vec<(ProjectId, String)> {
    store
        .reader()
        .unwrap()
        .remembered_commands()
        .unwrap()
        .into_iter()
        .map(|entry| (entry.project_id, entry.command))
        .collect()
}

fn recorded(store: &Store, task: &Task) -> Vec<String> {
    store
        .reader()
        .unwrap()
        .events(task.id)
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::RememberedCommandAllowed { command, .. } => Some(command),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn allowing_and_remembering_answers_the_card_and_saves_the_exact_command() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = builder(&store, &task).await;
    let card = ask(&store, &session, Some(COMMAND)).await;
    assert_eq!(card.remember_command.as_deref(), Some(COMMAND));
    assert_eq!(
        store.reader().unwrap().open_cards().unwrap(),
        vec![card.clone()]
    );

    let answered = store.writer().allow_and_remember(card.id).await.unwrap();

    let CardShape::Decision { answer, .. } = &answered.shape else {
        unreachable!("permission cards are decisions")
    };
    assert_eq!(answer.as_deref(), Some("allow"));
    assert_eq!(commands(&store), [(task.project_id, COMMAND.to_owned())]);
    let events = store.reader().unwrap().events(task.id).unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::DecisionAnswered { label, .. } if label == "Allow and remember for this project"
    )));
    assert!(store.writer().allow_and_remember(card.id).await.is_err());
    assert_eq!(commands(&store).len(), 1);
}

#[tokio::test]
async fn cards_without_an_eligible_command_cannot_be_remembered() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = builder(&store, &task).await;
    let card = ask(&store, &session, None).await;
    let error = store
        .writer()
        .allow_and_remember(card.id)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
    assert_eq!(store.reader().unwrap().open_cards().unwrap().len(), 1);

    let unsafe_card = store
        .writer()
        .request_command_permission_card(
            session.id,
            CardId::new(),
            "Run a shell command",
            "<p>command</p>",
            choices(),
            Some("npm test; id".to_owned()),
        )
        .await;
    assert!(unsafe_card.is_err());
    assert!(commands(&store).is_empty());
}

#[tokio::test]
async fn expired_cards_do_not_remember_anything() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = builder(&store, &task).await;
    let card = ask(&store, &session, Some(COMMAND)).await;
    store
        .writer()
        .expire_decision(card.id, "the crewmate stopped".to_owned())
        .await
        .unwrap();
    assert!(store.writer().allow_and_remember(card.id).await.is_err());
    assert!(commands(&store).is_empty());
}

#[tokio::test]
async fn only_an_exact_match_in_the_same_project_is_allowed_and_each_allow_is_recorded() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let other = new_task(&store, "/repos/other").await;
    let here = builder(&store, &task).await;
    let there = builder(&store, &other).await;
    let writer = store.writer();
    writer
        .remember_command(task.project_id, COMMAND.to_owned())
        .await
        .unwrap();
    writer
        .remember_command(task.project_id, COMMAND.to_owned())
        .await
        .unwrap();
    assert_eq!(commands(&store).len(), 1);

    assert!(allowed(&store, &here, COMMAND).await);
    assert!(allowed(&store, &here, COMMAND).await);
    for near_miss in [
        "cargo test --locked -p x",
        "cargo test",
        "cargo  test --locked",
        "cargo test --locked ",
        " cargo test --locked",
        "cargo test --locked;",
        "cargo test --locked\n",
        "cargo test '--locked'",
        "Cargo test --locked",
        "cargo test --lock%",
        "c\u{430}rgo test --locked",
    ] {
        assert!(!allowed(&store, &here, near_miss).await, "{near_miss:?}");
    }
    assert!(!allowed(&store, &there, COMMAND).await);
    assert_eq!(recorded(&store, &task), [COMMAND, COMMAND]);
    assert!(recorded(&store, &other).is_empty());
}

#[tokio::test]
async fn reviewers_cloud_workers_codex_and_stopped_crewmates_never_use_remembered_commands() {
    let (_dir, store) = open();
    for (index, (agent, role, location)) in [
        (
            AgentKind::Devin,
            SessionRole::Reviewer,
            WorkerLocation::Local,
        ),
        (
            AgentKind::Devin,
            SessionRole::Builder,
            WorkerLocation::Cloud,
        ),
        (
            AgentKind::Codex,
            SessionRole::Builder,
            WorkerLocation::Local,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let task = new_task(&store, &format!("/repos/{index}")).await;
        store
            .writer()
            .remember_command(task.project_id, COMMAND.to_owned())
            .await
            .unwrap();
        let session = session(&store, &task, agent, role, location).await;
        assert!(
            !allowed(&store, &session, COMMAND).await,
            "{agent} {role:?}"
        );
        let card = ask(&store, &session, Some(COMMAND)).await;
        assert_eq!(card.remember_command, None, "{agent} {role:?}");
        assert!(recorded(&store, &task).is_empty());
    }

    let task = new_task(&store, "/repos/stopped").await;
    store
        .writer()
        .remember_command(task.project_id, COMMAND.to_owned())
        .await
        .unwrap();
    let stopped = builder(&store, &task).await;
    store
        .writer()
        .set_session_state(stopped.id, SessionState::Dead, None)
        .await
        .unwrap();
    let outcome = store
        .writer()
        .allow_remembered_command(stopped.id, COMMAND.to_owned())
        .await;
    assert!(!matches!(outcome, Ok(true)));
    assert!(recorded(&store, &task).is_empty());
}

#[tokio::test]
async fn deleting_works_at_once_and_commands_survive_a_reopen() {
    let (dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = builder(&store, &task).await;
    for command in [COMMAND, "npm run lint"] {
        store
            .writer()
            .remember_command(task.project_id, command.to_owned())
            .await
            .unwrap();
    }
    assert!(allowed(&store, &session, COMMAND).await);
    store
        .writer()
        .forget_command(task.project_id, COMMAND.to_owned())
        .await
        .unwrap();
    assert!(!allowed(&store, &session, COMMAND).await);
    store.close().await;

    let reopened = Store::open(dir.path().join("crewdeck.db")).unwrap();
    assert_eq!(
        commands(&reopened),
        [(task.project_id, "npm run lint".to_owned())]
    );
    assert!(allowed(&reopened, &session, "npm run lint").await);
    assert!(!allowed(&reopened, &session, COMMAND).await);
    reopened.close().await;
}

#[tokio::test]
async fn removing_a_project_removes_its_commands_for_good() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let other = new_task(&store, "/repos/other").await;
    let writer = store.writer();
    for project in [task.project_id, other.project_id] {
        writer
            .remember_command(project, COMMAND.to_owned())
            .await
            .unwrap();
    }
    writer
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(task.project_id).await.unwrap();
    assert_eq!(commands(&store), [(other.project_id, COMMAND.to_owned())]);

    let again = writer
        .create_project("harbor", "/repos/harbor")
        .await
        .unwrap();
    assert_eq!(again.id, task.project_id);
    assert_eq!(commands(&store), [(other.project_id, COMMAND.to_owned())]);
    let moved = writer
        .create_project("harbor", "/repos/moved")
        .await
        .unwrap();
    assert!(!commands(&store).iter().any(|(id, _)| *id == moved.id));
}

#[tokio::test]
async fn unsafe_commands_and_unknown_projects_are_refused() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let writer = store.writer();
    for command in [
        "",
        "npm test; id",
        "npm test ",
        "bash x.sh",
        "git push",
        "npm publish",
        "npm --silent ci",
        "rm -rf sub",
        "cat .npmrc",
        "printenv",
        "pytest /home/u/other",
    ] {
        let error = writer
            .remember_command(task.project_id, command.to_owned())
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Invalid(_)), "{command:?}: {error}");
    }
    let error = writer
        .remember_command(ProjectId::new(), COMMAND.to_owned())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotFound { .. }), "{error}");
    assert!(commands(&store).is_empty());
}

#[tokio::test]
async fn a_saved_command_that_no_longer_passes_the_check_is_not_allowed() {
    let (dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = builder(&store, &task).await;
    let conn = Connection::open(dir.path().join("crewdeck.db")).unwrap();
    conn.execute(
        "INSERT INTO remembered_commands (project_id, command, created_at_ms) VALUES (?1, ?2, 1)",
        [task.project_id.to_string().as_str(), "rm -rf sub"],
    )
    .unwrap();
    drop(conn);
    assert_eq!(commands(&store).len(), 1);
    assert!(!allowed(&store, &session, "rm -rf sub").await);
    assert!(recorded(&store, &task).is_empty());
}

const BEFORE_REMEMBERED_COMMANDS: [&str; 25] = [
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_inbox.sql"),
    include_str!("../migrations/0003_ui.sql"),
    include_str!("../migrations/0004_crew_sessions.sql"),
    include_str!("../migrations/0005_decision_expiry.sql"),
    include_str!("../migrations/0006_settings.sql"),
    include_str!("../migrations/0007_first_mate.sql"),
    include_str!("../migrations/0008_first_mate_cards.sql"),
    include_str!("../migrations/0009_first_mate_reply.sql"),
    include_str!("../migrations/0010_waiting_decisions.sql"),
    include_str!("../migrations/0011_card_resume.sql"),
    include_str!("../migrations/0012_card_purpose.sql"),
    include_str!("../migrations/0013_recovery.sql"),
    include_str!("../migrations/0014_first_mate_prompt_done.sql"),
    include_str!("../migrations/0015_review.sql"),
    include_str!("../migrations/0016_session_model_identity.sql"),
    include_str!("../migrations/0017_assistant.sql"),
    include_str!("../migrations/0018_keyboard.sql"),
    include_str!("../migrations/0019_key_hints_shown.sql"),
    include_str!("../migrations/0020_schedules.sql"),
    include_str!("../migrations/0021_worker_location.sql"),
    include_str!("../migrations/0022_project_crew_agent.sql"),
    include_str!("../migrations/0023_notify_and_stay_awake.sql"),
    include_str!("../migrations/0024_directions.sql"),
    include_str!("../migrations/0025_attachments.sql"),
];

const V0_2_0_MIGRATIONS: usize = 21;

const OLD_ROWS: &str = r#"INSERT INTO projects (id, name, repo_path, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 1);
    INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000002', '018f3f3c-7f42-7000-8000-000000000001', 'work', '', 'waiting', 1, 1, 1);
    INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms, posted_by, purpose)
    VALUES ('018f3f3c-7f42-7000-8000-000000000003', '018f3f3c-7f42-7000-8000-000000000002', 'Run a shell command', '<p>body</p>', 'decision', '[{"id":"allow","label":"Allow once"},{"id":"reject","label":"Reject"}]', 1, 'crewmate', 'permission');"#;

fn old_database(path: &Path, migrations: usize, rows: &str) {
    let conn = Connection::open(path).unwrap();
    for migration in &BEFORE_REMEMBERED_COMMANDS[..migrations] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(migrations).unwrap())
        .unwrap();
    conn.execute_batch(OLD_ROWS).unwrap();
    conn.execute_batch(rows).unwrap();
}

async fn assert_old_rows_work(store: &Store) {
    let reader = store.reader().unwrap();
    let project = reader.projects().unwrap().remove(0);
    assert_eq!(project.name, "harbor");
    let cards = reader.open_cards().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].title, "Run a shell command");
    assert_eq!(cards[0].remember_command, None);
    assert!(commands(store).is_empty());
    let writer = store.writer();
    assert!(writer.allow_and_remember(cards[0].id).await.is_err());
    writer
        .answer_decision(cards[0].id, "allow", None)
        .await
        .unwrap();
    writer
        .remember_command(project.id, "cargo test".to_owned())
        .await
        .unwrap();
    assert_eq!(commands(store), [(project.id, "cargo test".to_owned())]);
}

#[tokio::test]
async fn a_database_from_before_remembered_commands_opens_unchanged_with_none() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    old_database(
        &path,
        BEFORE_REMEMBERED_COMMANDS.len(),
        r#"INSERT INTO inbox_messages (id, recipient_kind, body, created_at_ms)
        VALUES ('018f3f3c-7f42-7000-8000-000000000004', 'assistant', '{"type":"userText","text":"look"}', 1);
        INSERT INTO attachments (id, message_id, position, name, media_type, size_bytes, created_at_ms, content)
        VALUES ('018f3f3c-7f42-7000-8000-000000000005', '018f3f3c-7f42-7000-8000-000000000004', 0, 'notes.txt', 'text/plain', 5, 1, CAST('hello' AS BLOB));
        INSERT INTO task_attachments (task_id, attachment_id)
        VALUES ('018f3f3c-7f42-7000-8000-000000000002', '018f3f3c-7f42-7000-8000-000000000005');"#,
    );

    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let task = "018f3f3c-7f42-7000-8000-000000000002".parse().unwrap();
    let attached = reader.task_attachments(task).unwrap();
    assert_eq!(attached.len(), 1);
    assert_eq!(attached[0].name, "notes.txt");
    assert_eq!(
        reader.attachment_content(attached[0].id).unwrap().unwrap(),
        b"hello"
    );
    assert_old_rows_work(&store).await;
    store.close().await;
}

#[tokio::test]
async fn a_database_from_v0_2_0_opens_with_its_rows_and_no_commands() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    old_database(&path, V0_2_0_MIGRATIONS, "");

    let store = Store::open(&path).unwrap();
    assert_old_rows_work(&store).await;
    store.close().await;
}

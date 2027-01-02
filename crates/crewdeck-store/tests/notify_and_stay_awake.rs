#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::sync::Arc;

use crewdeck_store::{NewAgentSession, Store, WaitingCard};
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Card, CardId, CardPurpose, CardShape, DecisionOption,
    InboxMessage, InboxRecipient, ManualClock, SessionRole, SessionState, Task, WorkerLocation,
};
use rusqlite::Connection;
use tempfile::TempDir;

fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = open_at(&dir, 100);
    (dir, store)
}

fn open_at(dir: &TempDir, now_ms: i64) -> Store {
    let clock = Arc::new(ManualClock::new(now_ms));
    Store::open_with_clock(dir.path().join("crewdeck.db"), clock).unwrap()
}

async fn new_task(store: &Store, repo: &str) -> Task {
    let writer = store.writer();
    let project = writer.create_project("harbor", repo).await.unwrap();
    writer.create_task(project.id, "work", "").await.unwrap()
}

fn allow_or_reject() -> Vec<DecisionOption> {
    ["allow", "reject"]
        .map(|id| DecisionOption {
            id: id.to_owned(),
            label: id.to_owned(),
            recommended: false,
        })
        .to_vec()
}

fn question() -> CardShape {
    CardShape::Decision {
        options: allow_or_reject(),
        answer: None,
        expired_at_ms: None,
    }
}

async fn session(
    store: &Store,
    task: &Task,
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
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: id.to_string(),
                worktree_path: None,
                role,
                worker_location,
            },
            "do the work".to_owned(),
        )
        .await
        .unwrap()
}

fn message_for(store: &Store, session: &AgentSession) -> InboxMessage {
    store
        .reader()
        .unwrap()
        .oldest_unacknowledged_inbox_message(&InboxRecipient::CrewSession {
            session_id: session.id,
        })
        .unwrap()
        .unwrap()
}

async fn start_turn(store: &Store, session: &AgentSession) -> InboxMessage {
    let message = message_for(store, session);
    store
        .writer()
        .start_inbox_delivery(message.id)
        .await
        .unwrap()
}

async fn ask_permission(store: &Store, session: &AgentSession) -> Card {
    store
        .writer()
        .request_permission_card(
            session.id,
            CardId::new(),
            "Run a shell command",
            "<p>secret command</p>",
            allow_or_reject(),
        )
        .await
        .unwrap()
        .0
}

fn working(store: &Store) -> bool {
    store
        .reader()
        .unwrap()
        .local_crewmates_working(store.opened_at_ms())
        .unwrap()
}

#[tokio::test]
async fn both_switches_start_on_and_persist_when_turned_off() {
    let (dir, store) = open();
    let settings = store.reader().unwrap().settings().unwrap();
    assert!(settings.notify_cards && settings.stay_awake);
    store.writer().set_notify_cards(false).await.unwrap();
    let settings = store.reader().unwrap().settings().unwrap();
    assert!(!settings.notify_cards && settings.stay_awake);
    store.writer().set_stay_awake(false).await.unwrap();
    store.close().await;

    let reopened = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let settings = reopened.reader().unwrap().settings().unwrap();
    assert!(!settings.notify_cards && !settings.stay_awake);
    reopened.close().await;
}

#[tokio::test]
async fn a_card_that_needs_an_answer_is_taken_once_even_across_a_reopen() {
    let (dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let writer = store.writer();
    writer
        .emit_card(task.id, "Which database?", "<p>body</p>", question())
        .await
        .unwrap();
    let expected = [WaitingCard {
        purpose: CardPurpose::Decision,
        task_key: "HA-1".to_owned(),
        title: "Which database?".to_owned(),
    }];
    assert_eq!(store.reader().unwrap().unnoticed_cards().unwrap(), expected);
    assert_eq!(writer.take_unnoticed_cards().await.unwrap(), expected);
    assert!(writer.take_unnoticed_cards().await.unwrap().is_empty());
    store.close().await;

    let reopened = Store::open(dir.path().join("crewdeck.db")).unwrap();
    assert!(
        reopened
            .writer()
            .take_unnoticed_cards()
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(reopened.reader().unwrap().open_cards().unwrap().len(), 1);
    reopened.close().await;
}

#[tokio::test]
async fn notes_and_answered_cards_are_not_waiting_for_a_notification() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let writer = store.writer();
    writer
        .emit_card(task.id, "Landed", "<p>body</p>", CardShape::Note)
        .await
        .unwrap();
    let answered = writer
        .emit_card(task.id, "Which one?", "<p>body</p>", question())
        .await
        .unwrap();
    writer
        .answer_decision(answered.id, "allow", None)
        .await
        .unwrap();
    assert!(writer.take_unnoticed_cards().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_crewmate_works_from_the_start_of_its_turn_to_the_end() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = session(&store, &task, SessionRole::Builder, WorkerLocation::Local).await;
    assert!(!working(&store));
    let message = start_turn(&store, &session).await;
    assert!(working(&store));
    store
        .writer()
        .acknowledge_inbox_message(message.id)
        .await
        .unwrap();
    assert!(!working(&store));
}

#[tokio::test]
async fn a_returned_delivery_is_not_work() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = session(&store, &task, SessionRole::Builder, WorkerLocation::Local).await;
    let message = start_turn(&store, &session).await;
    store
        .writer()
        .return_inbox_delivery(message.id)
        .await
        .unwrap();
    assert!(!working(&store));
}

#[tokio::test]
async fn a_crewmate_that_waits_for_a_permission_answer_is_not_working() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let waiting = session(&store, &task, SessionRole::Builder, WorkerLocation::Local).await;
    start_turn(&store, &waiting).await;
    let card = ask_permission(&store, &waiting).await;
    assert!(!working(&store));

    let other_task = new_task(&store, "/repos/other").await;
    let other = session(
        &store,
        &other_task,
        SessionRole::Builder,
        WorkerLocation::Local,
    )
    .await;
    let message = start_turn(&store, &other).await;
    assert!(working(&store));
    store
        .writer()
        .acknowledge_inbox_message(message.id)
        .await
        .unwrap();
    assert!(!working(&store));

    store
        .writer()
        .answer_decision(card.id, "allow", None)
        .await
        .unwrap();
    assert!(working(&store));
}

#[tokio::test]
async fn cloud_and_stopped_crewmates_do_not_count_as_work_here() {
    let (_dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let cloud = session(&store, &task, SessionRole::Builder, WorkerLocation::Cloud).await;
    start_turn(&store, &cloud).await;
    assert!(!working(&store));

    let local_task = new_task(&store, "/repos/other").await;
    let local = session(
        &store,
        &local_task,
        SessionRole::Builder,
        WorkerLocation::Local,
    )
    .await;
    start_turn(&store, &local).await;
    assert!(working(&store));
    store
        .writer()
        .set_session_state(local.id, SessionState::Dead, None)
        .await
        .unwrap();
    assert!(!working(&store));
}

#[tokio::test]
async fn a_turn_cut_off_by_a_crash_counts_only_after_it_is_delivered_again() {
    let (dir, store) = open();
    let task = new_task(&store, "/repos/harbor").await;
    let session = session(&store, &task, SessionRole::Builder, WorkerLocation::Local).await;
    start_turn(&store, &session).await;
    store.close().await;

    let reopened = open_at(&dir, 105);
    assert!(!working(&reopened));
    start_turn(&reopened, &session).await;
    assert!(working(&reopened));
    reopened.close().await;
}

const SHIPPED: [&str; 22] = [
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
];

const V0_2_0_SCHEMA: usize = 21;

fn old_database(path: &Path, version: usize) {
    let conn = Connection::open(path).unwrap();
    for migration in &SHIPPED[..version] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(version).unwrap())
        .unwrap();
    conn.execute_batch(
        r#"INSERT INTO projects (id, name, repo_path, created_at_ms)
        VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 1);
        INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
        VALUES ('018f3f3c-7f42-7000-8000-000000000002', '018f3f3c-7f42-7000-8000-000000000001', 'work', '', 'waiting', 1, 1, 1);
        INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms, posted_by, purpose)
        VALUES ('018f3f3c-7f42-7000-8000-000000000003', '018f3f3c-7f42-7000-8000-000000000002', 'Which database?', '<p>body</p>', 'decision', '[{"id":"a","label":"A"},{"id":"b","label":"B"}]', 1, 'crewmate', 'decision');
        INSERT INTO inbox_messages (id, recipient_kind, body, created_at_ms, delivery_attempts)
        VALUES ('018f3f3c-7f42-7000-8000-000000000004', 'assistant', '{"type":"userText","text":"hello"}', 1, 1);
        INSERT INTO agent_settings (agent, model) VALUES ('claude', 'opus');"#,
    )
    .unwrap();
}

#[tokio::test]
async fn older_databases_open_with_their_data_and_both_switches_on() {
    for version in [V0_2_0_SCHEMA, SHIPPED.len()] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        old_database(&path, version);

        let store = Store::open(&path).unwrap();
        let reader = store.reader().unwrap();
        let settings = reader.settings().unwrap();
        assert!(settings.notify_cards && settings.stay_awake, "{version}");
        assert_eq!(
            Connection::open(&path)
                .unwrap()
                .query_row(
                    "SELECT model FROM agent_settings WHERE agent = 'claude'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
            "opus"
        );
        let cards = reader.open_cards().unwrap();
        assert_eq!(cards.len(), 1, "{version}");
        assert_eq!(cards[0].title, "Which database?");
        let message = reader
            .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
            .unwrap()
            .unwrap();
        assert_eq!(message.delivery_attempts, 1);
        assert!(!working(&store), "{version}");
        store.close().await;
    }
}

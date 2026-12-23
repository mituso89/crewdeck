#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;

use crewdeck_store::Store;
use crewdeck_types::{AgentKind, CareLevel, InboxRecipient};
use rusqlite::Connection;
use tempfile::TempDir;

fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    (dir, store)
}

const BEFORE_ASSISTANT_AGENT: [&str; 26] = [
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
    include_str!("../migrations/0026_remembered_commands.sql"),
];

const V0_2_0_MIGRATIONS: usize = 21;

const PROJECT: &str = "INSERT INTO projects (id, name, repo_path, care, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 'quick', 1);";
const MESSAGE: &str = r#"INSERT INTO inbox_messages (id, recipient_kind, body, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000004', 'assistant', '{"type":"userText","text":"hello"}', 1);"#;
const NEWEST_ROWS: &str = "UPDATE projects SET crew_agent = 'claude';
    UPDATE app_settings SET notify_cards = 0;
    INSERT INTO directions (id, project_id, text, created_at_ms, updated_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000005', '018f3f3c-7f42-7000-8000-000000000001', 'write tests first', 1, 1);
    INSERT INTO remembered_commands (project_id, command, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'cargo test', 1);";

fn old_database(path: &Path, migrations: usize, rows: &[&str]) {
    let conn = Connection::open(path).unwrap();
    for migration in &BEFORE_ASSISTANT_AGENT[..migrations] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(migrations).unwrap())
        .unwrap();
    conn.execute_batch("INSERT INTO agent_settings (agent, model) VALUES ('claude', 'opus');")
        .unwrap();
    for rows in rows {
        conn.execute_batch(rows).unwrap();
    }
}

#[tokio::test]
async fn an_upgrade_keeps_existing_users_on_devin_and_leaves_new_ones_unset() {
    for migrations in [V0_2_0_MIGRATIONS, BEFORE_ASSISTANT_AGENT.len()] {
        for (rows, expected) in [
            (&[][..], None),
            (&[PROJECT][..], Some(AgentKind::Devin)),
            (&[MESSAGE][..], Some(AgentKind::Devin)),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("crewdeck.db");
            old_database(&path, migrations, rows);

            let store = Store::open(&path).unwrap();
            let settings = store.reader().unwrap().settings().unwrap();
            assert_eq!(settings.assistant_agent, expected, "{migrations} {rows:?}");
            assert_eq!(settings.reviewer_agent, None);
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
            assert!(settings.notify_cards && settings.stay_awake);
            store.close().await;
        }
    }
}

#[tokio::test]
async fn an_upgrade_keeps_the_rows_of_v0_2_0_and_of_the_newest_schema() {
    for (migrations, rows, crew_agent) in [
        (V0_2_0_MIGRATIONS, &[PROJECT, MESSAGE][..], AgentKind::Devin),
        (
            BEFORE_ASSISTANT_AGENT.len(),
            &[PROJECT, MESSAGE, NEWEST_ROWS][..],
            AgentKind::Claude,
        ),
    ] {
        let newest = migrations == BEFORE_ASSISTANT_AGENT.len();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        old_database(&path, migrations, rows);

        let store = Store::open(&path).unwrap();
        let reader = store.reader().unwrap();
        let settings = reader.settings().unwrap();
        assert_eq!(settings.assistant_agent, Some(AgentKind::Devin));
        assert_eq!(settings.notify_cards, !newest);
        assert_eq!(
            reader.remembered_commands().unwrap().len(),
            usize::from(newest)
        );
        assert_eq!(reader.directions().unwrap().len(), usize::from(newest));
        let project = reader.projects().unwrap().remove(0);
        assert_eq!(project.name, "harbor");
        assert_eq!(project.care, CareLevel::Quick);
        assert_eq!(project.crew_agent, crew_agent);
        assert!(
            reader
                .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
                .unwrap()
                .is_some()
        );
        drop(reader);
        store.close().await;
    }
}

#[tokio::test]
async fn the_assistant_agent_is_settled_once_and_can_be_changed() {
    let (_dir, store) = open();
    let writer = store.writer();
    assert_eq!(
        writer
            .settle_assistant_agent(AgentKind::Claude)
            .await
            .unwrap(),
        AgentKind::Claude
    );
    assert_eq!(
        writer
            .settle_assistant_agent(AgentKind::Devin)
            .await
            .unwrap(),
        AgentKind::Claude
    );
    let project = writer.create_project("new", "/repos/new").await.unwrap();
    assert_eq!(project.crew_agent, AgentKind::Claude);

    writer.set_assistant_agent(AgentKind::Devin).await.unwrap();
    writer
        .set_reviewer_agent(Some(AgentKind::Claude))
        .await
        .unwrap();
    let settings = store.reader().unwrap().settings().unwrap();
    assert_eq!(settings.assistant_agent, Some(AgentKind::Devin));
    assert_eq!(settings.reviewer_agent, Some(AgentKind::Claude));
    let projects = store.reader().unwrap().projects().unwrap();
    assert_eq!(projects[0].crew_agent, AgentKind::Claude);

    writer.set_reviewer_agent(None).await.unwrap();
    let settings = store.reader().unwrap().settings().unwrap();
    assert_eq!(settings.reviewer_agent, None);
}

#[tokio::test]
async fn codex_is_refused_as_assistant_and_reviewer() {
    let (_dir, store) = open();
    let writer = store.writer();
    let codex = AgentKind::Codex;
    assert!(writer.set_assistant_agent(codex).await.is_err());
    assert!(writer.settle_assistant_agent(codex).await.is_err());
    assert!(writer.set_reviewer_agent(Some(codex)).await.is_err());
    let settings = store.reader().unwrap().settings().unwrap();
    assert_eq!(settings.assistant_agent, None);
    assert_eq!(settings.reviewer_agent, None);
}

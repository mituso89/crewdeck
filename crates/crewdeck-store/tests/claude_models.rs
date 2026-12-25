#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;

use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, FinishMode, ReviewRequest, ReviewVerdict, SessionRole,
    TaskEventKind, TaskId, TaskState, WorkerLocation, built_with_model,
};
use rusqlite::Connection;

const BEFORE_CLAUDE_MODELS: [&str; 28] = [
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
    include_str!("../migrations/0027_assistant_agent.sql"),
    include_str!("../migrations/0028_project_finish_mode.sql"),
];

const V0_2_0_MIGRATIONS: usize = 21;

const PROJECT: &str = "018f3f3c-7f42-7000-8000-000000000001";
const TASK: &str = "018f3f3c-7f42-7000-8000-000000000002";
const BUILDER: &str = "018f3f3c-7f42-7000-8000-000000000003";
const REVIEWER: &str = "018f3f3c-7f42-7000-8000-000000000004";
const UNREPORTED: &str = "018f3f3c-7f42-7000-8000-000000000005";
const REAL_ROWS: &str = r#"
    INSERT INTO projects (id, name, repo_path, care, reviewer_model, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 'default', 'sonnet', 1);
    INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000002', '018f3f3c-7f42-7000-8000-000000000001', 'Fix sync', 'brief', 'running', 1, 1, 1);
    INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, worktree_path, state, role, worker_location, created_at_ms, resolved_model)
    VALUES
        ('018f3f3c-7f42-7000-8000-000000000003', '018f3f3c-7f42-7000-8000-000000000002', 'claude', 'opus', 'ask', 'acp-1', '/work/1', 'active', 'builder', 'local', 1, 'claude-opus-5-5'),
        ('018f3f3c-7f42-7000-8000-000000000004', '018f3f3c-7f42-7000-8000-000000000002', 'devin', 'swe-2-1', NULL, 'acp-2', '/work/2', 'closed', 'reviewer', 'local', 2, 'swe-2-1'),
        ('018f3f3c-7f42-7000-8000-000000000005', '018f3f3c-7f42-7000-8000-000000000002', 'claude', 'opus', NULL, 'acp-3', NULL, 'closed', 'builder', 'local', 3, 'opus');
    INSERT INTO agent_settings (agent, model) VALUES ('claude', 'fable'), ('devin', 'swe-2'), ('codex', NULL);
    INSERT INTO task_events (task_id, at_ms, body)
    VALUES ('018f3f3c-7f42-7000-8000-000000000002', 1, '{"type":"sessionRecorded","sessionId":"018f3f3c-7f42-7000-8000-000000000003"}');
    INSERT INTO inbox_messages (id, recipient_kind, recipient_session_id, body, created_at_ms)
    VALUES ('018f3f3c-7f42-7000-8000-000000000006', 'crew_session', '018f3f3c-7f42-7000-8000-000000000003', '{"type":"userText","text":"hello"}', 1);
"#;
const NEWEST_ROWS: &str = r#"UPDATE projects SET crew_agent = 'claude', finish_mode = 'pullRequest';
    UPDATE app_settings SET assistant_agent = 'claude', reviewer_agent = 'devin';
    INSERT INTO task_events (task_id, at_ms, body) VALUES
        ('018f3f3c-7f42-7000-8000-000000000002', 2, '{"type":"pullRequestOpened","url":"https://github.com/acme/demo/pull/1","number":1,"branch":"crewdeck/1","head":"abc"}'),
        ('018f3f3c-7f42-7000-8000-000000000002', 3, '{"type":"pullRequestMergeCardPosted","cardId":"018f3f3c-7f42-7000-8000-000000000007","url":"https://github.com/acme/demo/pull/1","head":"abc","base":"main","baseHead":"def","checks":["build: passed"],"taskHead":"abc"}');"#;

fn old_database(path: &Path, migrations: usize, rows: &[&str]) {
    let conn = Connection::open(path).unwrap();
    for migration in &BEFORE_CLAUDE_MODELS[..migrations] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", i64::try_from(migrations).unwrap())
        .unwrap();
    for rows in rows {
        conn.execute_batch(rows).unwrap();
    }
}

#[tokio::test]
async fn an_upgrade_leaves_every_project_on_automatic_and_keeps_its_rows() {
    for (migrations, rows, crew_agent, finish_mode, events) in [
        (
            V0_2_0_MIGRATIONS,
            &[REAL_ROWS][..],
            AgentKind::Devin,
            FinishMode::Land,
            1,
        ),
        (
            BEFORE_CLAUDE_MODELS.len(),
            &[REAL_ROWS, NEWEST_ROWS][..],
            AgentKind::Claude,
            FinishMode::PullRequest,
            3,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        old_database(&path, migrations, rows);

        let store = Store::open(&path).unwrap();
        let reader = store.reader().unwrap();
        let project = reader.projects().unwrap().remove(0);
        assert_eq!(project.id.to_string(), PROJECT);
        assert_eq!(project.claude_builder_model, None);
        assert_eq!(project.reviewer_model.as_deref(), Some("sonnet"));
        assert_eq!(project.crew_agent, crew_agent);
        assert_eq!(project.finish_mode, finish_mode);

        let kept: Vec<(String, Option<String>)> = Connection::open(&path)
            .unwrap()
            .prepare("SELECT agent, model FROM agent_settings ORDER BY agent")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            kept,
            [
                ("claude".to_owned(), Some("fable".to_owned())),
                ("codex".to_owned(), None),
                ("devin".to_owned(), Some("swe-2".to_owned())),
            ]
        );

        let task_id: TaskId = TASK.parse().unwrap();
        assert_eq!(
            reader.task(task_id).unwrap().unwrap().state,
            TaskState::Running
        );
        assert_eq!(reader.events(task_id).unwrap().len(), events);
        let sessions = reader.sessions(task_id).unwrap();
        let seen: Vec<_> = sessions
            .iter()
            .map(|session| {
                (
                    session.id.to_string(),
                    session.model.as_str(),
                    session.used_model.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                (BUILDER.to_owned(), "opus", Some("claude-opus-5-5")),
                (REVIEWER.to_owned(), "swe-2-1", Some("swe-2-1")),
                (UNREPORTED.to_owned(), "opus", Some("opus")),
            ]
        );
        let models = reader.session_model_identities(task_id).unwrap();
        for session in &sessions {
            assert!(!models.was_refused(&session.id));
        }
        let builder: AgentSessionId = BUILDER.parse().unwrap();
        assert_eq!(
            reader
                .unacknowledged_inbox_messages(&crewdeck_types::InboxRecipient::CrewSession {
                    session_id: builder
                })
                .unwrap()
                .len(),
            1
        );
        drop(reader);

        store
            .writer()
            .record_session_model_identity(builder, "claude-sonnet-5-5")
            .await
            .unwrap();
        let reader = store.reader().unwrap();
        let first = &reader.sessions(task_id).unwrap()[..1];
        let models = reader.session_model_identities(task_id).unwrap();
        for model in ["claude-opus-5-5", "claude-sonnet-5-5"] {
            assert!(built_with_model(first, &models, model), "{model}");
        }
        assert!(!built_with_model(first, &models, "claude-opus-5-6"));
        drop(reader);
        store.close().await;
    }
}

#[tokio::test]
async fn the_claude_builder_model_is_kept_per_project() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let writer = store.writer();
    let first = writer.create_project("one", "/repos/one").await.unwrap();
    let second = writer.create_project("two", "/repos/two").await.unwrap();
    assert_eq!(first.claude_builder_model, None);

    let saved = writer
        .set_project_builder_model(first.id, Some("  claude-opus-5-6 ".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        saved.claude_builder_model.as_deref(),
        Some("claude-opus-5-6")
    );
    assert_eq!(saved.reviewer_model, None);
    let other = store.reader().unwrap().project(second.id).unwrap().unwrap();
    assert_eq!(other.claude_builder_model, None);

    writer.remove_project(first.id).await.unwrap();
    let again = writer.create_project("one", "/repos/one").await.unwrap();
    assert_eq!(
        again.claude_builder_model.as_deref(),
        Some("claude-opus-5-6")
    );
    for cleared in [Some("  ".to_owned()), None] {
        let project = writer
            .set_project_builder_model(first.id, cleared)
            .await
            .unwrap();
        assert_eq!(project.claude_builder_model, None);
    }
    assert!(
        writer
            .set_project_builder_model(crewdeck_types::ProjectId::new(), None)
            .await
            .is_err()
    );
    store.close().await;
}

#[tokio::test]
async fn a_review_is_kept_under_the_model_that_answered_and_never_under_the_builders() {
    for (answered, accepted) in [("claude-haiku-5-5", true), ("claude-opus-5-5", false)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        old_database(&path, BEFORE_CLAUDE_MODELS.len(), &[REAL_ROWS]);
        let store = Store::open(&path).unwrap();
        let writer = store.writer();
        let task_id: TaskId = TASK.parse().unwrap();
        let reviewer = AgentSessionId::new();
        writer
            .record_review_session(
                NewAgentSession {
                    id: reviewer,
                    task_id,
                    agent: AgentKind::Claude,
                    model: Some("claude-sonnet-5-5".to_owned()),
                    mode: None,
                    acp_session_id: "review".to_owned(),
                    worktree_path: None,
                    role: SessionRole::Reviewer,
                    worker_location: WorkerLocation::Local,
                },
                ReviewRequest {
                    head: "head".to_owned(),
                    base: "base".to_owned(),
                    builder_model: Some("claude-opus-5-5".to_owned()),
                    reviewer_model: "claude-sonnet-5-5".to_owned(),
                    asked_model: None,
                },
            )
            .await
            .unwrap();
        writer
            .record_session_model_identity(reviewer, answered)
            .await
            .unwrap();
        let review = writer
            .record_review(
                reviewer,
                ReviewVerdict::LooksGood,
                "sound".to_owned(),
                Vec::new(),
            )
            .await;
        let events = store.reader().unwrap().events(task_id).unwrap();
        let reviewed = events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::Reviewed { .. }));
        assert_eq!(reviewed, accepted, "{answered}");
        match review {
            Ok(review) => assert_eq!(review.reviewer_model, answered),
            Err(error) => assert!(
                error.to_string().contains("the model that built the work"),
                "{error}"
            ),
        }
        store.close().await;
    }
}

#[tokio::test]
async fn a_builder_model_from_before_a_load_still_cannot_review() {
    for (agent, first, second) in [
        (AgentKind::Devin, "swe-2-1", "gpt-6-luna"),
        (AgentKind::Codex, "gpt-6-luna", "gpt-6-sol"),
        (AgentKind::Claude, "claude-opus-5-5", "claude-sonnet-5-5"),
    ] {
        for fresh in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
            let writer = store.writer();
            let project = writer.create_project("demo", "/repos/demo").await.unwrap();
            let task = writer
                .create_task(project.id, "work", "brief")
                .await
                .unwrap();
            let session = |agent, model: &str, role| NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent,
                model: Some(model.to_owned()),
                mode: None,
                acp_session_id: "acp".to_owned(),
                worktree_path: None,
                role,
                worker_location: WorkerLocation::Local,
            };
            let builder = writer
                .record_session(
                    session(agent, first, SessionRole::Builder),
                    "opening prompt".to_owned(),
                )
                .await
                .unwrap();
            let reports_each_turn = crewdeck_types::reports_model_each_turn(agent);
            if reports_each_turn {
                writer
                    .record_session_model_identity(builder.id, first)
                    .await
                    .unwrap();
            }
            if fresh {
                writer
                    .replace_acp_session(builder.id, "fresh", Some(second.to_owned()))
                    .await
                    .unwrap();
            } else {
                writer
                    .record_loaded_model_identity(builder.id, second)
                    .await
                    .unwrap();
            }
            if reports_each_turn {
                writer
                    .record_session_model_identity(builder.id, second)
                    .await
                    .unwrap();
            }

            let reader = store.reader().unwrap();
            let sessions = reader.sessions(task.id).unwrap();
            let models = reader.session_model_identities(task.id).unwrap();
            drop(reader);
            assert_eq!(models.get(&builder.id).map(String::as_str), Some(second));
            for model in [first, second] {
                assert!(
                    built_with_model(&sessions, &models, model),
                    "{agent} {model} fresh {fresh}"
                );
                let refused = writer
                    .record_review_session(
                        session(AgentKind::Devin, model, SessionRole::Reviewer),
                        ReviewRequest {
                            head: "head".to_owned(),
                            base: "base".to_owned(),
                            builder_model: Some(second.to_owned()),
                            reviewer_model: model.to_owned(),
                            asked_model: None,
                        },
                    )
                    .await
                    .unwrap_err();
                assert!(
                    refused.to_string().contains("no different model available"),
                    "{agent} {model} fresh {fresh}: {refused}"
                );
            }
            store.close().await;
        }
    }
}

#[tokio::test]
async fn an_upgrade_keeps_every_full_claude_name_and_no_short_or_empty_one() {
    for (resolved, kept) in [
        (Some("claude-opus-5-5"), true),
        (Some("claude-opus-5-5[1m]"), true),
        (Some("us.anthropic.claude-opus-5-5-v1:0"), true),
        (Some("glm-5"), true),
        (Some("opus"), false),
        (Some("Opus"), false),
        (Some("opus[1m]"), false),
        (Some("sonnet"), false),
        (Some("haiku"), false),
        (Some("fable"), false),
        (Some("default"), false),
        (Some(""), false),
        (Some("  "), false),
        (None, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        old_database(&path, BEFORE_CLAUDE_MODELS.len(), &[REAL_ROWS]);
        Connection::open(&path)
            .unwrap()
            .execute(
                "UPDATE agent_sessions SET resolved_model = ?1 WHERE id = ?2",
                rusqlite::params![resolved, BUILDER],
            )
            .unwrap();
        let store = Store::open(&path).unwrap();
        let rows: Vec<(String, String)> = Connection::open(&path)
            .unwrap()
            .prepare("SELECT session_id, model FROM session_models")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let expected: Vec<_> = resolved
            .filter(|_| kept)
            .map(|model| (BUILDER.to_owned(), model.to_owned()))
            .into_iter()
            .collect();
        assert_eq!(rows, expected, "{resolved:?}");
        store.close().await;
    }
}

#[tokio::test]
async fn the_model_history_takes_only_text_and_one_row_per_session_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    old_database(&path, BEFORE_CLAUDE_MODELS.len(), &[REAL_ROWS]);
    let store = Store::open(&path).unwrap();
    let conn = Connection::open(&path).unwrap();
    let insert = |model: &dyn rusqlite::ToSql| {
        conn.execute(
            "INSERT INTO session_models (session_id, model) VALUES (?1, ?2)",
            rusqlite::params![BUILDER, model],
        )
        .map_err(|error| error.to_string())
    };
    let binary = insert(&vec![1_u8, 2]).unwrap_err();
    assert!(binary.contains("cannot store BLOB value"), "{binary}");
    let repeated = insert(&"claude-opus-5-5").unwrap_err();
    assert!(repeated.contains("UNIQUE constraint failed"), "{repeated}");
    let (strict, without_rowid): (bool, bool) = conn
        .query_row(
            "SELECT strict, wr FROM pragma_table_list WHERE name = 'session_models'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert!(strict);
    assert!(!without_rowid);
    let key: i64 = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('session_models') WHERE pk > 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(key, 2);
    store.close().await;
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;

use crewdeck_store::{
    AssistantAction, Error, LocalMergeCardDetails, NewAgentSession, Reader, SCHEMA_VERSION, Store,
    Writer,
};
use crewdeck_types::{
    AgentKind, AgentSessionId, CardId, CardPurpose, CardShape, CareLevel, DecisionOption,
    InboxMessageBody, InboxRecipient, KeyBinding, ProjectId, ReviewFinding, ReviewRequest,
    ReviewVerdict, SavedStart, SessionRole, SessionState, Task, TaskEventKind, TaskId, TaskState,
};
use rusqlite::Connection;
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    store: Store,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
        Self { dir, store }
    }

    fn db_path(&self) -> PathBuf {
        self.dir.path().join("crewdeck.db")
    }

    fn raw(&self) -> Connection {
        Connection::open(self.db_path()).unwrap()
    }

    async fn project(&self) -> ProjectId {
        self.store
            .writer()
            .create_project("demo", "/repos/demo")
            .await
            .unwrap()
            .id
    }

    async fn task_in(&self, state: TaskState) -> Task {
        let writer = self.store.writer();
        let project = self.project_for_tasks(&writer).await;
        let mut task = writer
            .create_task(project, "Fix the bug", "brief")
            .await
            .unwrap();
        for step in path_to(state) {
            task = writer.transition_task(task.id, *step, None).await.unwrap();
        }
        assert_eq!(task.state, state);
        task
    }

    async fn project_for_tasks(&self, writer: &Writer) -> ProjectId {
        let reader = self.store.reader().unwrap();
        match reader.projects().unwrap().first() {
            Some(project) => project.id,
            None => {
                writer
                    .create_project("demo", "/repos/demo")
                    .await
                    .unwrap()
                    .id
            }
        }
    }
}

fn path_to(state: TaskState) -> &'static [TaskState] {
    use TaskState::{Cancelled, Done, Failed, Queued, Running, Waiting};
    match state {
        Queued => &[],
        Running => &[Running],
        Waiting => &[Running, Waiting],
        Done => &[Running, Done],
        Failed => &[Running, Failed],
        Cancelled => &[Cancelled],
    }
}

fn decision(ids: &[&str]) -> CardShape {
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
async fn migrations_apply_from_empty_and_reopen_is_a_no_op() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let raw = fixture.raw();
    let version: i64 = raw
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let mode: String = raw
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    let mut statement = raw
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = statement
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        tables,
        [
            "agent_picture_support",
            "agent_sessions",
            "agent_settings",
            "app_settings",
            "assistant_actions",
            "assistant_session",
            "attachments",
            "cards",
            "directions",
            "inbox_messages",
            "key_bindings",
            "key_hints",
            "projects",
            "remembered_commands",
            "schedules",
            "task_attachments",
            "task_events",
            "tasks",
            "timers"
        ]
    );
    drop(statement);
    drop(raw);

    let Fixture { dir, store } = fixture;
    store.close().await;
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    assert_eq!(
        store
            .reader()
            .unwrap()
            .project(project)
            .unwrap()
            .unwrap()
            .name,
        "demo"
    );
    store.close().await;
}

#[test]
fn concurrent_opens_of_a_fresh_database_all_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let threads = 8;
    let barrier = Barrier::new(threads);
    let results: Vec<Result<Store, Error>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    Store::open(&path)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for result in &results {
        if let Err(err) = result {
            panic!("concurrent open failed: {err}");
        }
    }
    drop(results);
    let version: i64 = Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
}

#[tokio::test]
async fn a_read_only_reader_sees_committed_rows_while_the_writer_stays_open() {
    let fx = Fixture::new();
    let project = fx
        .store
        .writer()
        .create_project("p", "/repo")
        .await
        .unwrap();
    let task = fx
        .store
        .writer()
        .create_task(project.id, "Read me", "")
        .await
        .unwrap();

    let snapshot = Reader::open(fx.db_path()).unwrap().snapshot().unwrap();

    assert_eq!(snapshot.projects.len(), 1);
    assert_eq!(snapshot.tasks.len(), 1);
    assert_eq!(snapshot.tasks[0].id, task.id);
    fx.store.close().await;
}

#[test]
fn a_read_only_reader_refuses_an_older_schema_and_never_migrates_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION - 1)
        .unwrap();

    let err = Reader::open(&path).unwrap_err();

    assert!(
        matches!(err, Error::DatabaseTooOld { found, known } if found == SCHEMA_VERSION - 1 && known == SCHEMA_VERSION),
        "{err}"
    );
    let version: i64 = Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION - 1);
}

#[test]
fn a_read_only_reader_refuses_a_newer_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();

    let err = Reader::open(&path).unwrap_err();

    assert!(
        matches!(err, Error::DatabaseTooNew { found, known } if found == SCHEMA_VERSION + 1 && known == SCHEMA_VERSION),
        "{err}"
    );
}

#[tokio::test]
async fn open_refuses_a_database_from_a_newer_build() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
        .unwrap();
    let err = Store::open(&path).unwrap_err();
    assert!(
        matches!(err, Error::DatabaseTooNew { found, known } if found == SCHEMA_VERSION + 1 && known == SCHEMA_VERSION),
        "{err}"
    );
}

#[tokio::test]
async fn every_allowed_transition_succeeds_and_appends_one_event() {
    let fixture = Fixture::new();
    let reader = fixture.store.reader().unwrap();
    let mut checked = 0;
    for from in TaskState::ALL {
        for to in TaskState::ALL
            .into_iter()
            .filter(|to| from.can_transition_to(*to))
        {
            let task = fixture.task_in(from).await;
            let before = reader.events(task.id).unwrap().len();
            let reason = Some(format!("{from} to {to}"));
            let updated = fixture
                .store
                .writer()
                .transition_task(task.id, to, reason.clone())
                .await
                .unwrap();
            assert_eq!(updated.state, to);
            assert_eq!(reader.task(task.id).unwrap().unwrap(), updated);
            let events = reader.events(task.id).unwrap();
            assert_eq!(events.len(), before + 1);
            assert_eq!(
                events.last().unwrap().kind,
                TaskEventKind::StateChanged { from, to, reason }
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 10);
}

#[tokio::test]
async fn every_refused_transition_changes_nothing() {
    let fixture = Fixture::new();
    let reader = fixture.store.reader().unwrap();
    let mut checked = 0;
    for from in TaskState::ALL {
        for to in TaskState::ALL
            .into_iter()
            .filter(|to| !from.can_transition_to(*to))
        {
            let task = fixture.task_in(from).await;
            let events_before = reader.events(task.id).unwrap();
            let err = fixture
                .store
                .writer()
                .transition_task(task.id, to, None)
                .await
                .unwrap_err();
            assert!(
                matches!(err, Error::InvalidTransition { task_id, from: f, to: t } if task_id == task.id && f == from && t == to),
                "{err}"
            );
            assert_eq!(reader.task(task.id).unwrap().unwrap(), task);
            assert_eq!(reader.events(task.id).unwrap(), events_before);
            checked += 1;
        }
    }
    assert_eq!(checked, 36 - 10);
}

#[tokio::test]
async fn a_failed_event_append_rolls_back_the_whole_write() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let reader = fixture.store.reader().unwrap();
    fixture
        .raw()
        .execute_batch(
            "CREATE TRIGGER fail_event_append BEFORE INSERT ON task_events
             BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();

    let writer = fixture.store.writer();
    let err = writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Sqlite(_)), "{err}");
    assert_eq!(reader.task(task.id).unwrap().unwrap(), task);
    assert_eq!(reader.events(task.id).unwrap().len(), 1);

    let err = writer
        .create_task(task.project_id, "Second", "")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Sqlite(_)), "{err}");
    assert_eq!(
        reader.tasks(task.project_id).unwrap(),
        std::slice::from_ref(&task)
    );

    let err = writer
        .emit_card(task.id, "Note", "<p>hi</p>", CardShape::Note)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Sqlite(_)), "{err}");
    assert!(reader.cards(task.id).unwrap().is_empty());

    fixture
        .raw()
        .execute_batch("DROP TRIGGER fail_event_append")
        .unwrap();
    writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();
    assert_eq!(reader.events(task.id).unwrap().len(), 2);
}

#[tokio::test]
async fn task_events_are_append_only() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let raw = fixture.raw();
    let update = raw
        .execute("UPDATE task_events SET at_ms = 0", [])
        .unwrap_err();
    assert!(update.to_string().contains("append-only"), "{update}");
    let delete = raw.execute("DELETE FROM task_events", []).unwrap_err();
    assert!(delete.to_string().contains("append-only"), "{delete}");
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .events(task.id)
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn the_agent_self_approval_warning_is_recorded_once_per_task() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();

    let first = writer
        .record_agent_self_approval_configured(task.id)
        .await
        .unwrap();
    let second = writer
        .record_agent_self_approval_configured(task.id)
        .await
        .unwrap();

    assert!(first.is_some());
    assert_eq!(second, None);
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::AgentSelfApprovalConfigured))
            .count(),
        1
    );
    fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_writers_are_serialized_through_the_one_owner() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let mut handles = Vec::new();
    for worker in 0..16 {
        let writer = fixture.store.writer();
        handles.push(tokio::spawn(async move {
            let mut ids = Vec::new();
            for n in 0..20 {
                let task = writer
                    .create_task(project, format!("task {worker}-{n}"), "")
                    .await
                    .unwrap();
                writer
                    .transition_task(task.id, TaskState::Running, None)
                    .await
                    .unwrap();
                ids.push(task.id);
            }
            ids
        }));
    }
    let mut ids = Vec::new();
    for handle in handles {
        ids.extend(handle.await.unwrap());
    }
    assert_eq!(ids.len(), 320);

    let reader = fixture.store.reader().unwrap();
    let mut seqs = Vec::new();
    for id in &ids {
        let events = reader.events(*id).unwrap();
        assert!(matches!(events[0].kind, TaskEventKind::Created { .. }));
        assert!(matches!(
            events[1].kind,
            TaskEventKind::StateChanged {
                from: TaskState::Queued,
                to: TaskState::Running,
                ..
            }
        ));
        assert_eq!(events.len(), 2);
        seqs.extend(events.iter().map(|e| e.seq));
    }
    seqs.sort_unstable();
    assert_eq!(seqs, (1..=640).collect::<Vec<i64>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn racing_transitions_on_one_task_let_exactly_one_win() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let mut handles = Vec::new();
    for _ in 0..32 {
        let writer = fixture.store.writer();
        handles.push(tokio::spawn(async move {
            writer
                .transition_task(task.id, TaskState::Running, None)
                .await
        }));
    }
    let mut wins = 0;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => wins += 1,
            Err(Error::InvalidTransition {
                from: TaskState::Running,
                to: TaskState::Running,
                ..
            }) => {}
            Err(other) => panic!("unexpected error {other}"),
        }
    }
    assert_eq!(wins, 1);
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .events(task.id)
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn recording_a_second_open_session_is_refused_transactionally() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let first = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();

    let second = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-2".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            second,
            Error::OpenSessionExists { task_id, session_id }
                if task_id == task.id && session_id == first.id
        ),
        "{second}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.sessions(task.id).unwrap().len(), 1);
    assert_eq!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::SessionRecorded { .. }))
            .count(),
        1
    );

    writer
        .set_session_state(first.id, SessionState::Dead, None)
        .await
        .unwrap();
    let after_death = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-3".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            after_death,
            Error::OpenSessionExists { session_id, .. } if session_id == first.id
        ),
        "{after_death}"
    );
}

#[tokio::test]
async fn expired_decisions_leave_the_open_list_and_cannot_be_answered() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let (card, message) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission",
            "<p>allow?</p>",
            vec![
                DecisionOption {
                    id: "allow".to_owned(),
                    label: "Allow".to_owned(),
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
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.open_decisions(task.id).unwrap(), vec![card.clone()]);

    let expired = writer
        .expire_decision(card.id, "withdrawn".to_owned())
        .await
        .unwrap();
    let CardShape::Decision {
        expired_at_ms: Some(expired_at),
        ..
    } = expired.shape
    else {
        panic!("decision was not expired")
    };
    assert_eq!(reader.open_decisions(task.id).unwrap(), Vec::new());
    assert_eq!(expired.resolved_at_ms, Some(expired_at));
    assert!(
        reader
            .snapshot()
            .unwrap()
            .open_cards
            .iter()
            .all(|open| open.id != card.id)
    );
    let acknowledged: Option<i64> = fixture
        .raw()
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(acknowledged, Some(expired_at));
    let events = reader.events(task.id).unwrap();
    let expiry_events = events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                TaskEventKind::DecisionExpired { card_id, .. } if card_id == card.id
            )
        })
        .count();
    assert_eq!(expiry_events, 1);

    let again = writer
        .expire_decision(card.id, "again".to_owned())
        .await
        .unwrap();
    assert_eq!(again, expired);
    assert_eq!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::DecisionExpired { .. }))
            .count(),
        1
    );
    let err = writer
        .answer_decision(card.id, "allow", None)
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::CardExpired(id) if id == card.id),
        "{err}"
    );

    let (answered_card, _) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission",
            "<p>allow?</p>",
            vec![DecisionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                recommended: false,
            }],
        )
        .await
        .unwrap();
    writer
        .answer_decision(answered_card.id, "allow", None)
        .await
        .unwrap();
    let before = reader.events(task.id).unwrap().len();
    let unchanged = writer
        .expire_decision(answered_card.id, "late".to_owned())
        .await
        .unwrap();
    assert_eq!(
        unchanged.shape,
        reader.card(answered_card.id).unwrap().unwrap().shape
    );
    assert_eq!(reader.events(task.id).unwrap().len(), before);
}

#[tokio::test]
async fn expiring_a_sessions_permission_cards_touches_only_its_open_ones() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let other_task = fixture.task_in(TaskState::Running).await;
    let session = recorded_session(&fixture, &task).await;
    let other_session = recorded_session(&fixture, &other_task).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let options = || {
        vec![DecisionOption {
            id: "reject".to_owned(),
            label: "Reject".to_owned(),
            recommended: false,
        }]
    };
    let (pending, pending_message) = writer
        .request_permission_card(session.id, CardId::new(), "Pending", "<p>?</p>", options())
        .await
        .unwrap();
    let (seen, seen_message) = writer
        .request_permission_card(session.id, CardId::new(), "Seen", "<p>?</p>", options())
        .await
        .unwrap();
    writer
        .acknowledge_inbox_message(seen_message.id)
        .await
        .unwrap();
    let (answered, _) = writer
        .request_permission_card(session.id, CardId::new(), "Answered", "<p>?</p>", options())
        .await
        .unwrap();
    writer
        .answer_decision(answered.id, "reject", None)
        .await
        .unwrap();
    let plain = writer
        .emit_card(task.id, "Merge?", "<p>?</p>", decision(&["yes"]))
        .await
        .unwrap();
    let (other, other_message) = writer
        .request_permission_card(
            other_session.id,
            CardId::new(),
            "Other",
            "<p>?</p>",
            options(),
        )
        .await
        .unwrap();
    let before = reader.events(task.id).unwrap().len();

    let expired = writer
        .expire_session_permission_cards(session.id, "restarted".to_owned())
        .await
        .unwrap();
    let expired_ids: HashSet<_> = expired.iter().map(|card| card.id).collect();
    assert_eq!(expired_ids, HashSet::from([pending.id, seen.id]));
    assert_eq!(expired.len(), 2);
    assert!(expired.iter().all(|card| matches!(
        card.shape,
        CardShape::Decision {
            expired_at_ms: Some(_),
            ..
        }
    )));
    let open: Vec<_> = reader
        .open_decisions(task.id)
        .unwrap()
        .into_iter()
        .map(|card| card.id)
        .collect();
    assert_eq!(open, vec![plain.id]);
    assert_eq!(
        reader.open_decisions(other_task.id).unwrap(),
        vec![other.clone()]
    );
    let events = reader.events(task.id).unwrap();
    assert_eq!(events.len(), before + 2);
    for card_id in [pending.id, seen.id] {
        assert!(events.iter().any(|event| matches!(
            &event.kind,
            TaskEventKind::DecisionExpired { card_id: id, reason }
                if *id == card_id && reason == "restarted"
        )));
    }
    let acknowledged = |id: crewdeck_types::InboxMessageId| -> Option<i64> {
        fixture
            .raw()
            .query_row(
                "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert!(acknowledged(pending_message.id).is_some());
    assert_eq!(acknowledged(other_message.id), None);

    let again = writer
        .expire_session_permission_cards(session.id, "restarted".to_owned())
        .await
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(reader.events(task.id).unwrap().len(), before + 2);
    let err = writer
        .expire_session_permission_cards(AgentSessionId::new(), "restarted".to_owned())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err}");
}

#[tokio::test]
async fn decision_cards_take_exactly_one_valid_answer() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let body = "<p onclick=\"alert(1)\">Merge?</p><script>steal()</script>";

    let card = writer
        .emit_card(task.id, "Merge?", body, decision(&["yes", "no"]))
        .await
        .unwrap();
    assert_eq!(reader.card(card.id).unwrap().unwrap(), card);
    assert_eq!(reader.card(card.id).unwrap().unwrap().body_html, body);

    let err = writer
        .answer_decision(card.id, "maybe", None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    let answered = writer.answer_decision(card.id, "yes", None).await.unwrap();
    assert_eq!(
        answered.shape,
        CardShape::Decision {
            options: match decision(&["yes", "no"]) {
                CardShape::Decision { options, .. } => options,
                CardShape::Note => unreachable!(),
            },
            answer: Some("yes".to_owned()),
            expired_at_ms: None,
        }
    );
    assert_eq!(reader.card(card.id).unwrap().unwrap(), answered);
    let err = writer
        .answer_decision(card.id, "no", None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let kinds: Vec<TaskEventKind> = reader
        .events(task.id)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds[kinds.len() - 3..],
        [
            TaskEventKind::CardEmitted { card_id: card.id },
            TaskEventKind::DecisionAnswered {
                card_id: card.id,
                option_id: "yes".to_owned(),
                label: "Option yes".to_owned(),
                note: None,
            },
            TaskEventKind::StateChanged {
                from: TaskState::Waiting,
                to: TaskState::Running,
                reason: None,
            },
        ]
    );
}

#[tokio::test]
async fn answering_an_assistant_decision_wakes_the_assistant_with_the_chosen_label() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let mut inbox = fixture.store.subscribe_inbox();
    inbox.borrow_and_update();

    let card = writer
        .post_assistant_card(
            task.id,
            "Which database?",
            "<p>Pick.</p>",
            decision(&["pg", "lite"]),
        )
        .await
        .unwrap();
    assert!(!inbox.has_changed().unwrap());
    writer
        .answer_decision(card.id, "lite", Some("keep it small".to_owned()))
        .await
        .unwrap();
    assert!(inbox.has_changed().unwrap());

    let pending = fixture
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].body,
        InboxMessageBody::DecisionAnswered {
            task_id: task.id,
            card_id: card.id,
            option_id: "lite".to_owned(),
            label: "Option lite".to_owned(),
            note: Some("keep it small".to_owned()),
        }
    );
}

#[tokio::test]
async fn answering_a_card_the_assistant_did_not_post_sends_it_nothing() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let card = writer
        .emit_card(task.id, "Merge?", "<p>Merge?</p>", decision(&["yes", "no"]))
        .await
        .unwrap();
    writer.answer_decision(card.id, "yes", None).await.unwrap();
    let pending = fixture
        .store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert!(pending.is_empty(), "{pending:?}");
}

#[tokio::test]
async fn answering_a_crewmate_decision_wakes_the_assistant_but_a_permission_answer_does_not() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let (card, posted) = writer
        .post_session_card(
            session.id,
            "Which database?",
            "<p>Pick.</p>",
            decision(&["pg", "lite"]),
        )
        .await
        .unwrap();
    let (permission, requested) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission",
            "<p>allow?</p>",
            vec![DecisionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                recommended: false,
            }],
        )
        .await
        .unwrap();
    writer.acknowledge_inbox_message(posted.id).await.unwrap();
    writer
        .acknowledge_inbox_message(requested.id)
        .await
        .unwrap();

    writer
        .answer_decision(permission.id, "allow", None)
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    assert_eq!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap(),
        Vec::new()
    );

    writer.answer_decision(card.id, "lite", None).await.unwrap();
    let pending = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].body,
        InboxMessageBody::DecisionAnswered {
            task_id: task.id,
            card_id: card.id,
            option_id: "lite".to_owned(),
            label: "Option lite".to_owned(),
            note: None,
        }
    );
}

#[tokio::test]
async fn invalid_cards_are_refused() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();

    let note = writer
        .emit_card(task.id, "Done", "<p>ok</p>", CardShape::Note)
        .await
        .unwrap();
    let err = writer
        .answer_decision(note.id, "yes", None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let refused = [
        ("Pick", decision(&[])),
        ("Pick", decision(&["a", "a"])),
        ("Pick", decision(&["", "b"])),
        ("  ", CardShape::Note),
        (
            "Pick",
            CardShape::Decision {
                options: vec![DecisionOption {
                    id: "a".to_owned(),
                    label: "A".to_owned(),
                    recommended: false,
                }],
                answer: Some("a".to_owned()),
                expired_at_ms: None,
            },
        ),
    ];
    for (title, shape) in refused {
        let err = writer
            .emit_card(task.id, title, "", shape)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
    }
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.cards(task.id).unwrap(), [note]);
}

#[tokio::test]
async fn agent_sessions_round_trip_for_every_agent() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let mut recorded = Vec::new();
    let mut tasks = Vec::new();
    for (agent, mode) in [
        (AgentKind::Devin, None),
        (AgentKind::Claude, Some("default")),
        (AgentKind::Codex, Some("agent")),
    ] {
        let task = fixture.task_in(TaskState::Running).await;
        recorded.push(
            writer
                .record_session(
                    NewAgentSession {
                        id: AgentSessionId::new(),
                        task_id: task.id,
                        agent,
                        model: Some(format!("{agent}-model")),
                        mode: mode.map(str::to_owned),
                        acp_session_id: format!("{agent}-acp-1"),
                        worktree_path: None,
                        role: SessionRole::Builder,
                        worker_location: crewdeck_types::WorkerLocation::Local,
                    },
                    "opening prompt".to_owned(),
                )
                .await
                .unwrap(),
        );
        tasks.push(task);
    }
    let reader = fixture.store.reader().unwrap();
    let mut stored = Vec::new();
    let mut session_events = HashSet::new();
    for task in &tasks {
        stored.extend(reader.sessions(task.id).unwrap());
        session_events.extend(
            reader
                .events(task.id)
                .unwrap()
                .into_iter()
                .filter_map(|event| match event.kind {
                    TaskEventKind::SessionRecorded { session_id } => Some(session_id),
                    _ => None,
                }),
        );
    }
    stored.sort_by_key(|session| session.id);
    let mut expected = recorded.clone();
    expected.sort_by_key(|session| session.id);
    assert_eq!(stored, expected);
    assert_eq!(session_events, recorded.iter().map(|s| s.id).collect());

    let duplicate_task = fixture.task_in(TaskState::Running).await;
    let duplicate = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: duplicate_task.id,
                agent: AgentKind::Devin,
                model: Some("m".to_owned()),
                mode: None,
                acp_session_id: "devin-acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap_err();
    assert!(matches!(duplicate, Error::AlreadyExists(_)), "{duplicate}");
    assert_eq!(reader.sessions(duplicate_task.id).unwrap().len(), 0);
}

#[tokio::test]
async fn writes_against_missing_rows_or_empty_input_are_refused() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let err = writer
        .create_task(ProjectId::new(), "t", "")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            Error::NotFound {
                kind: "project",
                ..
            }
        ),
        "{err}"
    );
    let err = writer
        .transition_task(TaskId::new(), TaskState::Running, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { kind: "task", .. }), "{err}");
    let project = fixture.project().await;
    let err = writer
        .create_project("again", "/repos/demo")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ProjectAlreadyAdded(_)), "{err}");
    assert_eq!(fixture.store.reader().unwrap().projects().unwrap().len(), 1);
    let err = writer.create_task(project, " ", "").await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn writes_after_close_report_closed() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    fixture.store.close().await;
    let err = writer
        .create_project("late", "/repos/late")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Closed), "{err}");
}

#[tokio::test]
async fn update_session_settings_updates_the_row_and_appends_one_event() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("old-model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();

    let updated = writer
        .update_session_settings(session.id, "new-model", Some("ask".to_owned()))
        .await
        .unwrap();
    assert_eq!(updated.model, "new-model");
    assert_eq!(updated.mode.as_deref(), Some("ask"));
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.session(session.id).unwrap().unwrap(), updated);
    let events = reader.events(task.id).unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events.last().unwrap().kind,
        TaskEventKind::SessionSettingsChanged {
            session_id: session.id,
            model: "new-model".to_owned(),
            mode: Some("ask".to_owned()),
        }
    );
}

#[tokio::test]
async fn task_numbers_are_a_per_project_sequence() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let first_project = fixture.project().await;
    let second_project = writer
        .create_project("other", "/repos/other")
        .await
        .unwrap()
        .id;
    let mut numbers = Vec::new();
    for n in 0..3 {
        let task = writer
            .create_task(first_project, format!("t{n}"), "")
            .await
            .unwrap();
        numbers.push(task.number);
    }
    assert_eq!(numbers, [1, 2, 3]);
    let task = writer.create_task(second_project, "x", "").await.unwrap();
    assert_eq!(task.number, 1);
}

#[tokio::test]
async fn migration_from_version_1_backfills_numbers_and_resolved_cards() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../migrations/0001_initial.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", 1).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 1000);
             INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000002', '01960000-0000-7000-8000-000000000001', 'late', '', 'running', 2000, 2000),
                ('01960000-0000-7000-8000-000000000003', '01960000-0000-7000-8000-000000000001', 'early', '', 'waiting', 1000, 1000);
             INSERT INTO cards (id, task_id, title, body_html, kind, options, answer, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000004', '01960000-0000-7000-8000-000000000003', 'Merge?', '<p>x</p>', 'decision', '[]', 'yes', 3000),
                ('01960000-0000-7000-8000-000000000005', '01960000-0000-7000-8000-000000000003', 'Note', '<p>y</p>', 'note', NULL, NULL, 3000);
             INSERT INTO task_events (task_id, at_ms, body) VALUES
                ('01960000-0000-7000-8000-000000000003', 4000, '{\"type\":\"decisionAnswered\",\"cardId\":\"01960000-0000-7000-8000-000000000004\",\"optionId\":\"yes\"}');",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let tasks = reader
        .tasks("01960000-0000-7000-8000-000000000001".parse().unwrap())
        .unwrap();
    let number_of = |title: &str| tasks.iter().find(|t| t.title == title).unwrap().number;
    assert_eq!(number_of("early"), 1);
    assert_eq!(number_of("late"), 2);
    let answered = reader
        .card("01960000-0000-7000-8000-000000000004".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(answered.resolved_at_ms, Some(4000));
    let note = reader
        .card("01960000-0000-7000-8000-000000000005".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(note.resolved_at_ms, None);
    store.close().await;
}

#[tokio::test]
async fn decision_with_two_recommended_options_is_refused() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let shape = CardShape::Decision {
        options: vec![
            DecisionOption {
                id: "a".to_owned(),
                label: "A".to_owned(),
                recommended: true,
            },
            DecisionOption {
                id: "b".to_owned(),
                label: "B".to_owned(),
                recommended: true,
            },
        ],
        answer: None,
        expired_at_ms: None,
    };
    let err = writer
        .emit_card(task.id, "Pick", "", shape)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn answering_with_a_note_resolves_the_card_and_records_the_note() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let card = writer
        .emit_card(task.id, "Merge?", "", decision(&["yes", "no"]))
        .await
        .unwrap();
    assert_eq!(card.resolved_at_ms, None);
    let answered = writer
        .answer_decision(card.id, "yes", Some("ship it".to_owned()))
        .await
        .unwrap();
    assert!(answered.resolved_at_ms.is_some());
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events[events.len() - 2].kind,
        TaskEventKind::DecisionAnswered {
            card_id: card.id,
            option_id: "yes".to_owned(),
            label: "Option yes".to_owned(),
            note: Some("ship it".to_owned()),
        }
    );
    let events_before = events.len();
    writer
        .answer_decision(card.id, "no", Some("   ".to_owned()))
        .await
        .unwrap_err();
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .events(task.id)
            .unwrap()
            .len(),
        events_before
    );
}

#[tokio::test]
async fn blank_answer_notes_are_dropped() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let card = writer
        .emit_card(task.id, "Merge?", "", decision(&["yes"]))
        .await
        .unwrap();
    writer
        .answer_decision(card.id, "yes", Some("  ".to_owned()))
        .await
        .unwrap();
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events[events.len() - 2].kind,
        TaskEventKind::DecisionAnswered {
            card_id: card.id,
            option_id: "yes".to_owned(),
            label: "Option yes".to_owned(),
            note: None,
        }
    );
}

#[tokio::test]
async fn unchanged_session_settings_write_nothing_and_blank_mode_becomes_none() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let before = reader.events(task.id).unwrap();

    let unchanged = writer
        .update_session_settings(session.id, "model", None)
        .await
        .unwrap();
    assert_eq!(unchanged, session);
    assert_eq!(reader.events(task.id).unwrap(), before);

    let blanked = writer
        .update_session_settings(session.id, "model", Some("  ".to_owned()))
        .await
        .unwrap();
    assert_eq!(blanked, session);
    assert_eq!(reader.events(task.id).unwrap(), before);
}

#[tokio::test]
async fn invalid_or_unknown_session_settings_updates_are_refused() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let error = writer
        .update_session_settings(session.id, " ", None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
    let error = writer
        .update_session_settings(AgentSessionId::new(), "model", None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            Error::NotFound {
                kind: "session",
                ..
            }
        ),
        "{error}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.session(session.id).unwrap().unwrap(), session);
    assert_eq!(reader.events(task.id).unwrap().len(), 3);
}

#[tokio::test]
async fn acknowledge_note_resolves_exactly_once() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let note = writer
        .emit_card(task.id, "Note", "<p>hi</p>", CardShape::Note)
        .await
        .unwrap();
    let decision = writer
        .emit_card(task.id, "Merge?", "", decision(&["yes"]))
        .await
        .unwrap();

    let err = writer.acknowledge_note(decision.id).await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let acknowledged = writer.acknowledge_note(note.id).await.unwrap();
    assert!(acknowledged.resolved_at_ms.is_some());
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .card(note.id)
            .unwrap()
            .unwrap(),
        acknowledged
    );
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert_eq!(
        events.last().unwrap().kind,
        TaskEventKind::NoteAcknowledged { card_id: note.id }
    );

    let err = writer.acknowledge_note(note.id).await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn answering_the_last_open_decision_moves_a_waiting_task_back_to_running() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let merge = writer
        .emit_card(task.id, "Merge?", "", decision(&["yes", "no"]))
        .await
        .unwrap();
    writer
        .emit_card(task.id, "Note", "", CardShape::Note)
        .await
        .unwrap();
    let events_before = reader.events(task.id).unwrap().len();

    writer.answer_decision(merge.id, "no", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    let events = reader.events(task.id).unwrap();
    assert_eq!(events.len(), events_before + 2);
    assert_eq!(
        events[events.len() - 2..]
            .iter()
            .map(|event| event.kind.clone())
            .collect::<Vec<_>>(),
        [
            TaskEventKind::DecisionAnswered {
                card_id: merge.id,
                option_id: "no".to_owned(),
                label: "Option no".to_owned(),
                note: None,
            },
            TaskEventKind::StateChanged {
                from: TaskState::Waiting,
                to: TaskState::Running,
                reason: None,
            },
        ]
    );
}

#[tokio::test]
async fn answering_a_local_merge_card_leaves_the_task_waiting() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let card = writer
        .emit_local_merge_card(
            task.id,
            "Merge Fix the bug?",
            "<p>ready</p>",
            decision(&["land", "discard"]),
            LocalMergeCardDetails {
                branch: "crewdeck/task/test".to_owned(),
                base: "main".to_owned(),
                base_head: "fedcba9876543210".to_owned(),
                head: "0123456789abcdef".to_owned(),
            },
        )
        .await
        .unwrap();

    writer.answer_decision(card.id, "land", None).await.unwrap();

    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    assert!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .all(|event| !matches!(
                event.kind,
                TaskEventKind::StateChanged {
                    from: TaskState::Waiting,
                    to: TaskState::Running,
                    ..
                }
            ))
    );
    assert!(reader.events(task.id).unwrap().iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::LocalMergeCardPosted {
            card_id: event_card,
            base_head: Some(base_head),
            ..
        } if *event_card == card.id && base_head.as_str() == "fedcba9876543210"
    )));
}

fn local_merge_card(base_head: &str) -> LocalMergeCardDetails {
    LocalMergeCardDetails {
        branch: "crewdeck/task/test".to_owned(),
        base: "main".to_owned(),
        base_head: base_head.to_owned(),
        head: "0123456789abcdef".to_owned(),
    }
}

#[tokio::test]
async fn replacing_an_open_local_merge_card_expires_it_and_posts_the_new_choices() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let old = writer
        .emit_local_merge_card(
            task.id,
            "Merge Fix the bug?",
            "<p>ready</p>",
            decision(&["land", "discard"]),
            local_merge_card("old-base"),
        )
        .await
        .unwrap();

    let new = writer
        .replace_open_local_merge_card(
            old.id,
            "<p>rebase first</p>",
            decision(&["discard"]),
            local_merge_card("new-base"),
            "the target moved",
        )
        .await
        .unwrap()
        .expect("a replacement card");

    assert_eq!(new.title, old.title);
    assert_eq!(new.shape, decision(&["discard"]));
    assert_eq!(new.purpose, CardPurpose::Merge);
    assert!(matches!(
        reader.card(old.id).unwrap().unwrap().shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: Some(_),
            ..
        }
    ));
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    assert!(reader.events(task.id).unwrap().iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::LocalMergeCardPosted {
            card_id,
            base_head: Some(base_head),
            ..
        } if *card_id == new.id && base_head == "new-base"
    )));
}

#[tokio::test]
async fn an_answered_local_merge_card_is_not_replaced() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let card = writer
        .emit_local_merge_card(
            task.id,
            "Merge Fix the bug?",
            "<p>ready</p>",
            decision(&["land", "discard"]),
            local_merge_card("old-base"),
        )
        .await
        .unwrap();
    writer.answer_decision(card.id, "land", None).await.unwrap();

    let replaced = writer
        .replace_open_local_merge_card(
            card.id,
            "<p>rebase first</p>",
            decision(&["discard"]),
            local_merge_card("new-base"),
            "the target moved",
        )
        .await
        .unwrap();

    assert_eq!(replaced, None);
    assert_eq!(reader.cards(task.id).unwrap().len(), 1);
}

#[tokio::test]
async fn acknowledging_a_card_marked_not_to_resume_leaves_the_task_waiting() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let note = writer
        .emit_card_without_resume(task.id, "Note", "", CardShape::Note)
        .await
        .unwrap();

    writer.acknowledge_note(note.id).await.unwrap();

    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
}

#[tokio::test]
async fn resolving_a_card_leaves_a_task_that_is_not_waiting_alone() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let note = writer
        .emit_card(task.id, "Note", "", CardShape::Note)
        .await
        .unwrap();
    writer.acknowledge_note(note.id).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    assert_eq!(
        reader.events(task.id).unwrap().last().unwrap().kind,
        TaskEventKind::NoteAcknowledged { card_id: note.id }
    );
}

#[tokio::test]
async fn open_cards_put_answers_before_notes_and_oldest_first() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let task = fixture.task_in(TaskState::Running).await;
    for (title, shape) in [
        ("first note", CardShape::Note),
        ("first question", decision(&["yes"])),
        ("second note", CardShape::Note),
        ("second question", decision(&["yes"])),
    ] {
        writer.emit_card(task.id, title, "", shape).await.unwrap();
    }

    let snapshot = fixture.store.reader().unwrap().snapshot().unwrap();
    assert_eq!(
        snapshot
            .open_cards
            .iter()
            .map(|card| card.title.as_str())
            .collect::<Vec<_>>(),
        [
            "first question",
            "second question",
            "first note",
            "second note"
        ]
    );
}

#[tokio::test]
async fn snapshot_is_consistent_and_ordered() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = fixture.project().await;
    let waiting = fixture.task_in(TaskState::Waiting).await;
    let running = fixture.task_in(TaskState::Running).await;
    let merge = writer
        .emit_card(waiting.id, "Merge?", "", decision(&["yes"]))
        .await
        .unwrap();
    let note = writer
        .emit_card(running.id, "Note", "", CardShape::Note)
        .await
        .unwrap();
    writer.answer_decision(merge.id, "yes", None).await.unwrap();

    let snapshot = fixture.store.reader().unwrap().snapshot().unwrap();
    assert_eq!(snapshot.projects.len(), 1);
    assert_eq!(snapshot.projects[0].id, project);
    assert!(snapshot.tasks.len() >= 2);
    assert!(
        snapshot
            .tasks
            .windows(2)
            .all(|pair| pair[0].number <= pair[1].number)
    );
    assert_eq!(snapshot.open_cards.len(), 1);
    assert_eq!(snapshot.open_cards[0].id, note.id);
    assert!(!snapshot.activity.is_empty());
    assert_eq!(
        snapshot.last_seq,
        snapshot.activity.iter().map(|e| e.seq).max().unwrap()
    );
    assert!(
        snapshot
            .activity
            .windows(2)
            .all(|pair| pair[0].seq < pair[1].seq)
    );
    assert!(snapshot.activity.len() <= 50);
}

#[tokio::test]
async fn snapshot_keys_each_task_by_its_own_project() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let demo = fixture.project().await;
    let other = writer
        .create_project("My Project", "/repos/other")
        .await
        .unwrap()
        .id;
    let first = writer.create_task(demo, "First", "").await.unwrap();
    let elsewhere = writer.create_task(other, "Elsewhere", "").await.unwrap();
    let second = writer.create_task(demo, "Second", "").await.unwrap();

    let snapshot = fixture.store.reader().unwrap().snapshot().unwrap();
    let keys = snapshot
        .task_keys
        .iter()
        .map(|entry| (entry.task_id, entry.key.as_str()))
        .collect::<HashMap<_, _>>();

    assert_eq!(snapshot.task_keys.len(), 3);
    assert_eq!(
        keys,
        HashMap::from([
            (first.id, "DE-1"),
            (second.id, "DE-2"),
            (elsewhere.id, "MP-1"),
        ])
    );
}

#[tokio::test]
async fn snapshot_activity_is_capped_at_fifty_events() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    for n in 0..60 {
        writer
            .emit_card(task.id, format!("card {n}"), "", CardShape::Note)
            .await
            .unwrap();
    }
    let snapshot = fixture.store.reader().unwrap().snapshot().unwrap();
    assert_eq!(snapshot.activity.len(), 50);
    assert_eq!(snapshot.last_seq, snapshot.activity.last().unwrap().seq);
}

async fn recorded_session(fixture: &Fixture, task: &Task) -> crewdeck_types::AgentSession {
    let session = fixture
        .store
        .writer()
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: Some("ask".to_owned()),
                acp_session_id: format!("acp-{}", AgentSessionId::new()),
                worktree_path: Some("/worktrees/task".to_owned()),
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let recipient = InboxRecipient::CrewSession {
        session_id: session.id,
    };
    for message in reader.unacknowledged_inbox_messages(&recipient).unwrap() {
        fixture
            .store
            .writer()
            .acknowledge_inbox_message(message.id)
            .await
            .unwrap();
    }
    session
}

#[tokio::test]
async fn migration_from_version_two_defaults_existing_sessions_to_active() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("../migrations/0001_initial.sql"))
        .unwrap();
    conn.execute_batch(include_str!("../migrations/0002_inbox.sql"))
        .unwrap();
    conn.pragma_update(None, "user_version", 2).unwrap();
    conn.execute(
        "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES ('00000000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 10)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms) VALUES ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001', 'task', 'brief', 'queued', 10, 10)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, created_at_ms) VALUES ('00000000-0000-7000-8000-000000000003', '00000000-0000-7000-8000-000000000002', 'devin', 'model', NULL, 'acp', 10)",
        [],
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let session = reader
        .session("00000000-0000-7000-8000-000000000003".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(session.state, SessionState::Active);
    assert_eq!(session.worktree_path, None);
    assert_eq!(reader.open_sessions().unwrap().len(), 1);
    store.close().await;
}

#[tokio::test]
async fn session_state_transitions_write_events_and_dead_messages() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let same = writer
        .set_session_state(session.id, SessionState::Active, None)
        .await
        .unwrap();
    assert_eq!(same, session);
    let before_events = fixture.store.reader().unwrap().events(task.id).unwrap();

    let dead = writer
        .set_session_state(
            session.id,
            SessionState::Dead,
            Some("process exited".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(dead.state, SessionState::Dead);
    let reader = fixture.store.reader().unwrap();
    let events = reader.events(task.id).unwrap();
    assert_eq!(events.len(), before_events.len() + 1);
    assert_eq!(
        events.last().unwrap().kind,
        TaskEventKind::SessionStateChanged {
            session_id: session.id,
            from: SessionState::Active,
            to: SessionState::Dead,
            reason: Some("process exited".to_owned()),
        }
    );
    let message = reader
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .unwrap()
        .unwrap();
    assert_eq!(
        message.body,
        InboxMessageBody::SessionDied {
            session_id: session.id,
            reason: "process exited".to_owned(),
        }
    );

    let revived = writer
        .set_session_state(session.id, SessionState::Active, Some("resumed".to_owned()))
        .await
        .unwrap();
    assert_eq!(revived.state, SessionState::Active);
    let closed = writer
        .set_session_state(session.id, SessionState::Closed, None)
        .await
        .unwrap();
    assert_eq!(closed.state, SessionState::Closed);
    assert_eq!(reader.open_sessions().unwrap().len(), 0);
    let err = writer
        .set_session_state(session.id, SessionState::Active, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn post_session_card_writes_the_card_event_and_assistant_message() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let (card, message) = writer
        .post_session_card(session.id, "findings", "<p>body</p>", CardShape::Note)
        .await
        .unwrap();
    assert_eq!(card.task_id, task.id);
    assert_eq!(message.recipient, InboxRecipient::Assistant);
    assert_eq!(
        message.body,
        InboxMessageBody::CardPosted {
            session_id: session.id,
            card_id: card.id,
        }
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.card(card.id).unwrap().unwrap(), card);
    assert!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .any(|event| event.kind == TaskEventKind::CardEmitted { card_id: card.id })
    );
}

#[tokio::test]
async fn permission_cards_and_status_reports_write_their_assistant_messages() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let (card, permission_message) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission: touch gate.txt",
            "<p>exec</p>",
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
    assert_eq!(
        permission_message.body,
        InboxMessageBody::PermissionRequested {
            session_id: session.id,
            card_id: card.id,
        }
    );

    let (waiting, status_message) = writer
        .report_session_status(session.id, TaskState::Waiting, "needs an answer".to_owned())
        .await
        .unwrap();
    assert_eq!(waiting.state, TaskState::Waiting);
    assert_eq!(
        status_message.body,
        InboxMessageBody::StatusReported {
            session_id: session.id,
            state: TaskState::Waiting,
            reason: "needs an answer".to_owned(),
        }
    );
    let reader = fixture.store.reader().unwrap();
    let messages = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(messages.len(), 2);
}

#[tokio::test]
async fn a_status_report_in_the_current_state_reaches_the_assistant_without_a_state_change() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let reader = fixture.store.reader().unwrap();
    let events_before = reader.events(task.id).unwrap();

    let (running, message) = writer
        .report_session_status(
            session.id,
            TaskState::Running,
            "reading the code".to_owned(),
        )
        .await
        .unwrap();

    assert_eq!(running.state, TaskState::Running);
    assert_eq!(
        message.body,
        InboxMessageBody::StatusReported {
            session_id: session.id,
            state: TaskState::Running,
            reason: "reading the code".to_owned(),
        }
    );
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    let events_after = reader.events(task.id).unwrap();
    assert_eq!(events_after.len(), events_before.len() + 1);
    assert_eq!(
        events_after.last().unwrap().kind,
        TaskEventKind::StatusReported {
            session_id: session.id,
            state: TaskState::Running,
            reason: "reading the code".to_owned(),
        }
    );
    let messages = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(message.body, InboxMessageBody::StatusReported { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn a_crew_done_or_failed_report_leaves_the_task_open_until_the_assistant_settles_it() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let reader = fixture.store.reader().unwrap();
    let events_before = reader.events(task.id).unwrap();

    for state in [TaskState::Done, TaskState::Failed] {
        let (open, message) = writer
            .report_session_status(session.id, state, format!("crew says {state}"))
            .await
            .unwrap();
        assert_eq!(open.state, TaskState::Running);
        assert_eq!(
            message.body,
            InboxMessageBody::StatusReported {
                session_id: session.id,
                state,
                reason: format!("crew says {state}"),
            }
        );
    }
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    let events_after = reader.events(task.id).unwrap();
    assert_eq!(events_after.len(), events_before.len() + 2);
    assert!(
        events_after[events_before.len()..]
            .iter()
            .all(|event| matches!(event.kind, TaskEventKind::StatusReported { .. }))
    );

    let (waiting, _) = writer
        .report_session_status(session.id, TaskState::Waiting, "needs the user".to_owned())
        .await
        .unwrap();
    assert_eq!(waiting.state, TaskState::Waiting);
    let (running, _) = writer
        .report_session_status(session.id, TaskState::Running, "back at it".to_owned())
        .await
        .unwrap();
    assert_eq!(running.state, TaskState::Running);

    let (settled, _) = writer
        .settle_task(
            task.id,
            TaskState::Done,
            "checks pass".to_owned(),
            "Done".to_owned(),
            "<p>checks pass</p>".to_owned(),
        )
        .await
        .unwrap();
    assert_eq!(settled.state, TaskState::Done);
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Done
    );
}

fn state_changes(events: &[crewdeck_types::TaskEvent]) -> Vec<(TaskState, TaskState)> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::StateChanged { from, to, .. } => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn steering_a_waiting_task_with_no_open_decision_resumes_it() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let reader = fixture.store.reader().unwrap();
    writer
        .report_session_status(session.id, TaskState::Waiting, "pick a database".to_owned())
        .await
        .unwrap();
    writer
        .emit_card(task.id, "Note", "<p>fyi</p>", CardShape::Note)
        .await
        .unwrap();

    let message = writer
        .steer_session(session.id, "use sqlite")
        .await
        .unwrap();

    assert_eq!(
        message.recipient,
        InboxRecipient::CrewSession {
            session_id: session.id
        }
    );
    assert_eq!(
        message.body,
        InboxMessageBody::UserText {
            text: "use sqlite".to_owned(),
            attachments: Vec::new(),
        }
    );
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    assert_eq!(
        state_changes(&reader.events(task.id).unwrap())
            .last()
            .copied(),
        Some((TaskState::Waiting, TaskState::Running))
    );
}

#[tokio::test]
async fn steering_a_task_waiting_on_an_open_decision_keeps_it_waiting() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let reader = fixture.store.reader().unwrap();
    writer
        .report_session_status(session.id, TaskState::Waiting, "pick one".to_owned())
        .await
        .unwrap();
    writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["a", "b"]))
        .await
        .unwrap();

    writer.steer_session(session.id, "hold on").await.unwrap();

    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    assert_eq!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::CrewSession {
                session_id: session.id
            })
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn settling_a_waiting_task_as_done_expires_its_open_decision_and_goes_through_running() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let card = writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );

    let (settled, _) = writer
        .settle_task(
            task.id,
            TaskState::Done,
            "finished".to_owned(),
            "Done".to_owned(),
            "<p>finished</p>".to_owned(),
        )
        .await
        .unwrap();

    assert_eq!(settled.state, TaskState::Done);
    assert!(reader.open_decisions(task.id).unwrap().is_empty());
    let CardShape::Decision { expired_at_ms, .. } = reader.card(card.id).unwrap().unwrap().shape
    else {
        panic!("still a decision");
    };
    assert!(expired_at_ms.is_some());
    let changes = state_changes(&reader.events(task.id).unwrap());
    assert_eq!(
        changes[changes.len() - 2..],
        [
            (TaskState::Waiting, TaskState::Running),
            (TaskState::Running, TaskState::Done)
        ]
    );
}

#[tokio::test]
async fn a_task_whose_crewmate_died_with_an_open_decision_settles_as_failed() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let session = recorded_session(&fixture, &task).await;
    let (card, _) = writer
        .post_session_card(
            session.id,
            "Which DB?",
            "<p>?</p>",
            decision(&["lite", "pg"]),
        )
        .await
        .unwrap();
    writer
        .set_session_state(session.id, SessionState::Dead, Some("crashed".to_owned()))
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );

    let (settled, receipt) = writer
        .settle_task(
            task.id,
            TaskState::Failed,
            "the crewmate died".to_owned(),
            "Failed".to_owned(),
            "<p>the crewmate died</p>".to_owned(),
        )
        .await
        .unwrap();

    assert_eq!(settled.state, TaskState::Failed);
    assert_eq!(receipt.shape, CardShape::Note);
    assert!(reader.open_decisions(task.id).unwrap().is_empty());
    assert!(
        reader
            .card(card.id)
            .unwrap()
            .unwrap()
            .resolved_at_ms
            .is_some()
    );
}

#[tokio::test]
async fn acknowledging_with_a_crew_report_is_one_write() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let crew = InboxRecipient::CrewSession {
        session_id: session.id,
    };
    let reader = fixture.store.reader().unwrap();

    let first = writer.post_user_text(crew.clone(), "do it").await.unwrap();
    let (acknowledged, report) = writer
        .acknowledge_with_crew_report(first.id, session.id, "it is done")
        .await
        .unwrap();
    assert_eq!(acknowledged.id, first.id);
    assert!(acknowledged.acknowledged_at_ms.is_some());
    assert_eq!(report.recipient, InboxRecipient::Assistant);
    assert_eq!(
        report.body,
        InboxMessageBody::CrewReport {
            session_id: session.id,
            report: "it is done".to_owned(),
        }
    );
    assert!(
        reader
            .unacknowledged_inbox_messages(&crew)
            .unwrap()
            .is_empty()
    );

    let second = writer.post_user_text(crew.clone(), "again").await.unwrap();
    let err = writer
        .acknowledge_with_crew_report(second.id, AgentSessionId::new(), "lost")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { .. }), "{err}");
    let pending = reader.unacknowledged_inbox_messages(&crew).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, second.id);
    let reports = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].id, report.id);
}

#[tokio::test]
async fn session_scoped_writes_refuse_a_closed_session() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    writer
        .set_session_state(session.id, SessionState::Closed, None)
        .await
        .unwrap();
    let err = writer
        .post_session_card(session.id, "late", "body", CardShape::Note)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    let err = writer
        .report_session_status(session.id, TaskState::Waiting, "late".to_owned())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn card_watch_wakes_for_new_cards_and_decision_answers() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let mut watch = fixture.store.subscribe_cards();
    let before = *watch.borrow();
    let card = writer
        .emit_card(task.id, "pick", "body", decision(&["a", "b"]))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), watch.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(*watch.borrow() > before);
    let mid = *watch.borrow();
    writer.answer_decision(card.id, "a", None).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), watch.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(*watch.borrow() > mid);
}

#[tokio::test]
async fn settings_defaults_have_no_models() {
    let fixture = Fixture::new();

    let settings = fixture.store.reader().unwrap().settings().unwrap();

    assert_eq!(settings.agent_models.len(), AgentKind::ALL.len());
    assert!(
        settings
            .agent_models
            .iter()
            .all(|model| model.model.is_none())
    );
    assert_eq!(settings.agent_models[0].agent, AgentKind::Devin);
    assert_eq!(settings.agent_models[1].agent, AgentKind::Claude);
    assert_eq!(settings.agent_models[2].agent, AgentKind::Codex);
}

#[tokio::test]
async fn settings_writes_persist_across_reopen() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    writer
        .set_agent_model(AgentKind::Claude, Some("claude-best".to_owned()))
        .await
        .unwrap();
    writer
        .set_agent_model(AgentKind::Devin, Some("devin-best".to_owned()))
        .await
        .unwrap();
    let path = fixture.db_path();
    fixture.store.close().await;

    let reopened = Store::open(path).unwrap();
    let settings = reopened.reader().unwrap().settings().unwrap();

    assert_eq!(
        settings
            .agent_models
            .iter()
            .find(|model| model.agent == AgentKind::Claude)
            .unwrap()
            .model
            .as_deref(),
        Some("claude-best")
    );
    reopened.close().await;
}

#[tokio::test]
async fn clearing_an_agent_model_with_none_or_whitespace_removes_it() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    writer
        .set_agent_model(AgentKind::Codex, Some("gpt".to_owned()))
        .await
        .unwrap();
    writer
        .set_agent_model(AgentKind::Codex, None)
        .await
        .unwrap();
    writer
        .set_agent_model(AgentKind::Claude, Some("claude".to_owned()))
        .await
        .unwrap();
    writer
        .set_agent_model(AgentKind::Claude, Some("   ".to_owned()))
        .await
        .unwrap();

    let settings = fixture.store.reader().unwrap().settings().unwrap();

    assert!(
        settings
            .agent_models
            .iter()
            .all(|model| model.model.is_none())
    );
}

fn binding(command: &str, keys: Option<&str>) -> KeyBinding {
    KeyBinding {
        command: command.to_owned(),
        keys: keys.map(str::to_owned),
    }
}

#[tokio::test]
async fn key_bindings_and_learned_and_shown_keys_persist_across_reopen() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .keyboard()
            .unwrap()
            .bindings
            .is_empty()
    );
    writer
        .set_key_bindings(
            vec![
                binding("board.toggle", Some("Mod+Shift+B")),
                binding("card.putAside", None),
            ],
            Vec::new(),
        )
        .await
        .unwrap();
    writer
        .mark_key_shown("board.toggle".to_owned())
        .await
        .unwrap();
    writer
        .mark_key_learned("board.toggle".to_owned())
        .await
        .unwrap();
    writer
        .mark_key_learned("board.toggle".to_owned())
        .await
        .unwrap();
    writer
        .mark_key_shown("settings.open".to_owned())
        .await
        .unwrap();
    writer
        .mark_key_shown("settings.open".to_owned())
        .await
        .unwrap();
    let path = fixture.db_path();
    fixture.store.close().await;

    let reopened = Store::open(path).unwrap();
    let keyboard = reopened.reader().unwrap().keyboard().unwrap();

    assert_eq!(
        keyboard.bindings,
        vec![
            binding("board.toggle", Some("Mod+Shift+B")),
            binding("card.putAside", None),
        ]
    );
    assert_eq!(keyboard.learned, vec!["board.toggle".to_owned()]);
    assert_eq!(
        keyboard.shown,
        vec!["board.toggle".to_owned(), "settings.open".to_owned()]
    );
    reopened.close().await;
}

#[tokio::test]
async fn key_bindings_swap_in_one_write_and_reset_removes_the_override() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    writer
        .set_key_bindings(
            vec![
                binding("board.toggle", Some("Mod+1")),
                binding("deck.list", Some("Mod+2")),
            ],
            Vec::new(),
        )
        .await
        .unwrap();
    writer
        .set_key_bindings(
            vec![
                binding("board.toggle", Some("Mod+2")),
                binding("deck.list", Some("Mod+1")),
            ],
            vec!["card.next".to_owned()],
        )
        .await
        .unwrap();
    writer
        .set_key_bindings(Vec::new(), vec!["deck.list".to_owned()])
        .await
        .unwrap();

    let keyboard = fixture.store.reader().unwrap().keyboard().unwrap();

    assert_eq!(
        keyboard.bindings,
        vec![binding("board.toggle", Some("Mod+2"))]
    );
}

#[tokio::test]
async fn a_key_bound_twice_or_malformed_is_refused_and_nothing_is_written() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    writer
        .set_key_bindings(vec![binding("board.toggle", Some("Mod+B"))], Vec::new())
        .await
        .unwrap();

    let taken = writer
        .set_key_bindings(
            vec![
                binding("card.putAside", None),
                binding("deck.list", Some("Mod+B")),
            ],
            Vec::new(),
        )
        .await;
    let blank = writer
        .set_key_bindings(vec![binding("deck.list", Some("  "))], Vec::new())
        .await;
    let spaced = writer
        .set_key_bindings(vec![binding("deck.list", Some("Mod+ B"))], Vec::new())
        .await;
    let repeated = writer
        .set_key_bindings(
            vec![
                binding("deck.list", Some("Mod+D")),
                binding("deck.list", Some("Mod+E")),
            ],
            Vec::new(),
        )
        .await;
    let unnamed = writer.mark_key_learned(String::new()).await;
    let unnamed_shown = writer.mark_key_shown(String::new()).await;

    assert!(matches!(taken, Err(Error::Invalid(_))));
    assert!(matches!(blank, Err(Error::Invalid(_))));
    assert!(matches!(spaced, Err(Error::Invalid(_))));
    assert!(matches!(repeated, Err(Error::Invalid(_))));
    assert!(matches!(unnamed, Err(Error::Invalid(_))));
    assert!(matches!(unnamed_shown, Err(Error::Invalid(_))));
    let keyboard = fixture.store.reader().unwrap().keyboard().unwrap();
    assert_eq!(
        keyboard.bindings,
        vec![binding("board.toggle", Some("Mod+B"))]
    );
    assert!(keyboard.learned.is_empty());
    assert!(keyboard.shown.is_empty());
}

#[tokio::test]
async fn removing_a_project_with_an_open_task_is_refused() {
    let fixture = Fixture::new();
    for state in [TaskState::Queued, TaskState::Running, TaskState::Waiting] {
        let task = fixture.task_in(state).await;
        let error = fixture
            .store
            .writer()
            .remove_project(task.project_id)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "this project has open tasks; finish or cancel them first"
        );
        assert!(
            matches!(error, Error::ProjectHasOpenTasks(id) if id == task.project_id),
            "{error}"
        );
    }
}

#[tokio::test]
async fn removing_a_project_with_only_finished_tasks_hides_it_but_keeps_rows() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer
        .create_project("finished", "/repos/finished")
        .await
        .unwrap();
    let task = writer
        .create_task(project.id, "Done work", "brief")
        .await
        .unwrap();
    writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();
    writer
        .emit_card(task.id, "Note", "<p>done</p>", CardShape::Note)
        .await
        .unwrap();
    writer
        .transition_task(task.id, TaskState::Done, None)
        .await
        .unwrap();

    writer.remove_project(project.id).await.unwrap();

    let reader = fixture.store.reader().unwrap();
    assert!(reader.projects().unwrap().is_empty());
    assert!(reader.project(project.id).unwrap().is_none());
    let snapshot = reader.snapshot().unwrap();
    assert!(snapshot.projects.is_empty());
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.open_cards.is_empty());
    assert!(snapshot.activity.is_empty());
    let raw = fixture.raw();
    let projects: i64 = raw
        .query_row("SELECT COUNT(*) FROM projects", [], |row| row.get(0))
        .unwrap();
    let tasks: i64 = raw
        .query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))
        .unwrap();
    let events: i64 = raw
        .query_row("SELECT COUNT(*) FROM task_events", [], |row| row.get(0))
        .unwrap();
    let removed: Option<i64> = raw
        .query_row(
            "SELECT removed_at_ms FROM projects WHERE id = ?1",
            [project.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((projects, tasks), (1, 1));
    assert!(events > 0);
    assert!(removed.is_some());
    assert!(fixture.dir.path().exists());
}

#[tokio::test]
async fn readding_a_removed_project_path_revives_the_same_project() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer
        .create_project("old name", "/repos/revive")
        .await
        .unwrap();
    let project = writer
        .set_project_crew_agent(project.id, AgentKind::Claude)
        .await
        .unwrap();
    writer.remove_project(project.id).await.unwrap();

    let revived = writer
        .create_project("new name", "/repos/revive")
        .await
        .unwrap();

    assert_eq!(revived.id, project.id);
    assert_eq!(revived.name, "new name");
    assert_eq!(revived.created_at_ms, project.created_at_ms);
    assert_eq!(revived.crew_agent, AgentKind::Claude);
    assert_eq!(
        fixture.store.reader().unwrap().projects().unwrap(),
        vec![revived]
    );
}

#[tokio::test]
async fn adding_an_active_project_path_twice_is_a_typed_error() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    writer
        .create_project("one", "/repos/duplicate")
        .await
        .unwrap();

    let error = writer
        .create_project("two", "/repos/duplicate")
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::ProjectAlreadyAdded(ref path) if path == "/repos/duplicate"),
        "{error}"
    );
}

#[tokio::test]
async fn migration_from_schema_five_keeps_existing_projects_active() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let conn = Connection::open(&path).unwrap();
    for migration in [
        include_str!("../migrations/0001_initial.sql"),
        include_str!("../migrations/0002_inbox.sql"),
        include_str!("../migrations/0003_ui.sql"),
        include_str!("../migrations/0004_crew_sessions.sql"),
        include_str!("../migrations/0005_decision_expiry.sql"),
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 5).unwrap();
    conn.execute(
        "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
        (
            ProjectId::new().to_string(),
            "schema five",
            "/repos/schema-five",
            1_i64,
        ),
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();

    let projects = store.reader().unwrap().projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].name, "schema five");
    store.close().await;
}

#[tokio::test]
async fn change_watch_wakes_for_every_committed_write_and_not_for_a_failed_one() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let mut changes = fixture.store.subscribe_changes();
    let cards = fixture.store.subscribe_cards();
    let inbox = fixture.store.subscribe_inbox();
    let (cards_before, inbox_before) = (*cards.borrow(), *inbox.borrow());

    let task = writer
        .create_task(project, "Fix the bug", "brief")
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    let after_create = *changes.borrow_and_update();
    writer
        .transition_task(task.id, TaskState::Running, None)
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    let after_transition = *changes.borrow_and_update();
    assert!(after_transition > after_create);
    assert_eq!(*cards.borrow(), cards_before);
    assert_eq!(*inbox.borrow(), inbox_before);

    writer
        .transition_task(task.id, TaskState::Queued, None)
        .await
        .unwrap_err();
    assert!(!changes.has_changed().unwrap());
}

#[tokio::test]
async fn post_user_message_writes_an_assistant_message_and_validates_input() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();

    let message = writer
        .post_user_message(project, "  build the thing  ".to_owned())
        .await
        .unwrap();

    assert_eq!(message.recipient, InboxRecipient::Assistant);
    assert_eq!(
        message.body,
        InboxMessageBody::UserMessage {
            project_id: project,
            text: "  build the thing  ".to_owned(),
            attachments: Vec::new(),
        }
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(
        reader
            .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
            .unwrap()
            .unwrap(),
        message
    );

    let err = writer
        .post_user_message(project, "   ".to_owned())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    let missing = ProjectId::new();
    let err = writer
        .post_user_message(missing, "hello".to_owned())
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::NotFound { kind: "project", ref id } if id == &missing.to_string()),
        "{err}"
    );
}

#[tokio::test]
async fn create_task_from_message_dedupes_without_a_second_created_event() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(project, "build the thing".to_owned())
        .await
        .unwrap();

    let (task, created) = writer
        .create_task_from_message(project, "Build it", "brief", message.id, None)
        .await
        .unwrap();
    assert!(created);
    let (again, created_again) = writer
        .create_task_from_message(project, "Build it", "another brief", message.id, None)
        .await
        .unwrap();
    assert!(!created_again);
    assert_eq!(again, task);

    let reader = fixture.store.reader().unwrap();
    let task_id = task.id;
    assert_eq!(reader.tasks_from_message(message.id).unwrap(), vec![task]);
    assert_eq!(
        reader
            .events(task_id)
            .unwrap()
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::Created { .. }))
            .count(),
        1
    );

    let missing = writer
        .create_task_from_message(
            project,
            "Other",
            "brief",
            crewdeck_types::InboxMessageId::new(),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            missing,
            Error::NotFound {
                kind: "inbox message",
                ..
            }
        ),
        "{missing}"
    );
}

#[tokio::test]
async fn settle_task_transitions_expires_decisions_and_writes_a_receipt_in_one_write() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let (decision, permission_message) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission: touch gate.txt",
            "<p>exec</p>",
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
    let events_before = fixture
        .store
        .reader()
        .unwrap()
        .events(task.id)
        .unwrap()
        .len();

    let (settled, receipt) = writer
        .settle_task(
            task.id,
            TaskState::Done,
            "work is complete".to_owned(),
            format!("Done: {}", task.title),
            "<p>work is complete</p>".to_owned(),
        )
        .await
        .unwrap();

    assert_eq!(settled.state, TaskState::Done);
    assert_eq!(receipt.task_id, task.id);
    assert_eq!(receipt.title, format!("Done: {}", task.title));
    assert_eq!(receipt.shape, CardShape::Note);
    let reader = fixture.store.reader().unwrap();
    assert!(reader.open_decisions(task.id).unwrap().is_empty());
    let card = reader.card(decision.id).unwrap().unwrap();
    let CardShape::Decision { expired_at_ms, .. } = card.shape else {
        panic!("still a decision");
    };
    assert!(expired_at_ms.is_some());
    let events = reader.events(task.id).unwrap();
    assert!(events.iter().any(|event| matches!(
        event.kind,
        TaskEventKind::StateChanged {
            from: TaskState::Running,
            to: TaskState::Done,
            reason: Some(ref reason),
        } if reason == "work is complete"
    )));
    assert!(events.iter().any(|event| matches!(
        event.kind,
        TaskEventKind::DecisionExpired { card_id, ref reason }
            if card_id == decision.id && reason == "the task was settled"
    )));
    assert!(events.iter().any(|event| matches!(
        event.kind,
        TaskEventKind::CardEmitted { card_id } if card_id == receipt.id
    )));
    assert!(events.len() >= events_before + 3);
    let conn = fixture.raw();
    let acknowledged: Option<i64> = conn
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [permission_message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(acknowledged.is_some());
}

#[tokio::test]
async fn migration_from_version_7_records_who_posted_each_card() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let conn = Connection::open(&path).unwrap();
    for migration in [
        include_str!("../migrations/0001_initial.sql"),
        include_str!("../migrations/0002_inbox.sql"),
        include_str!("../migrations/0003_ui.sql"),
        include_str!("../migrations/0004_crew_sessions.sql"),
        include_str!("../migrations/0005_decision_expiry.sql"),
        include_str!("../migrations/0006_settings.sql"),
        include_str!("../migrations/0007_first_mate.sql"),
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 7).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES ('00000000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 10);
         INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms) VALUES ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001', 'task', 'brief', 'running', 1, 10, 10);
         INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms) VALUES
             ('00000000-0000-7000-8000-000000000011', '00000000-0000-7000-8000-000000000002', 'Crew', '', 'decision', '[{\"id\":\"lite\",\"label\":\"SQLite\",\"recommended\":false}]', 10),
             ('00000000-0000-7000-8000-000000000012', '00000000-0000-7000-8000-000000000002', 'Permission', '', 'decision', '[{\"id\":\"allow\",\"label\":\"Allow\",\"recommended\":false}]', 10),
             ('00000000-0000-7000-8000-000000000013', '00000000-0000-7000-8000-000000000002', 'App', '', 'decision', '[{\"id\":\"yes\",\"label\":\"Yes\",\"recommended\":false}]', 10);
         INSERT INTO inbox_messages (id, recipient_kind, body, created_at_ms, acknowledged_at_ms) VALUES
             ('00000000-0000-7000-8000-000000000021', 'first_mate', '{\"type\":\"cardPosted\",\"sessionId\":\"00000000-0000-7000-8000-000000000031\",\"cardId\":\"00000000-0000-7000-8000-000000000011\"}', 10, 11),
             ('00000000-0000-7000-8000-000000000022', 'first_mate', '{\"type\":\"permissionRequested\",\"sessionId\":\"00000000-0000-7000-8000-000000000031\",\"cardId\":\"00000000-0000-7000-8000-000000000012\"}', 10, 11);",
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    let posted_by = |id: &str| -> String {
        Connection::open(&path)
            .unwrap()
            .query_row("SELECT posted_by FROM cards WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .unwrap()
    };
    assert_eq!(
        posted_by("00000000-0000-7000-8000-000000000011"),
        "crewmate"
    );
    assert_eq!(
        posted_by("00000000-0000-7000-8000-000000000012"),
        "permission"
    );
    assert_eq!(posted_by("00000000-0000-7000-8000-000000000013"), "app");
    let resume_on_resolve: bool = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT resume_on_resolve FROM cards WHERE id = '00000000-0000-7000-8000-000000000013'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(resume_on_resolve);

    let writer = store.writer();
    let reader = store.reader().unwrap();
    for (card, option) in [
        ("00000000-0000-7000-8000-000000000012", "allow"),
        ("00000000-0000-7000-8000-000000000013", "yes"),
    ] {
        writer
            .answer_decision(card.parse().unwrap(), option, None)
            .await
            .unwrap();
    }
    assert_eq!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap(),
        Vec::new()
    );
    writer
        .answer_decision(
            "00000000-0000-7000-8000-000000000011".parse().unwrap(),
            "lite",
            None,
        )
        .await
        .unwrap();
    let pending = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert!(
        matches!(
            &pending[0].body,
            InboxMessageBody::DecisionAnswered { label, .. } if label == "SQLite"
        ),
        "{pending:?}"
    );
    store.close().await;
}

#[tokio::test]
async fn migration_from_version_5_adds_the_task_origin_column() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let conn = Connection::open(&path).unwrap();
    for migration in [
        include_str!("../migrations/0001_initial.sql"),
        include_str!("../migrations/0002_inbox.sql"),
        include_str!("../migrations/0003_ui.sql"),
        include_str!("../migrations/0004_crew_sessions.sql"),
        include_str!("../migrations/0005_decision_expiry.sql"),
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 5).unwrap();
    conn.execute(
        "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES ('00000000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 10)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms) VALUES ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001', 'task', 'brief', 'queued', 1, 10, 10)",
        [],
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    let version: i64 = Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let conn = Connection::open(&path).unwrap();
    let column: String = conn
        .query_row(
            "SELECT name FROM pragma_table_info('tasks') WHERE name = 'origin_message_id'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(column, "origin_message_id");
    let index: String = conn
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'index' AND name = 'tasks_by_origin'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(index, "tasks_by_origin");
    store.close().await;
}

#[tokio::test]
async fn a_status_report_with_a_state_change_appends_only_the_state_change() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let reader = fixture.store.reader().unwrap();
    let events_before = reader.events(task.id).unwrap();

    writer
        .report_session_status(session.id, TaskState::Waiting, "needs an answer".to_owned())
        .await
        .unwrap();

    let events_after = reader.events(task.id).unwrap();
    assert_eq!(events_after.len(), events_before.len() + 1);
    assert!(matches!(
        events_after.last().unwrap().kind,
        TaskEventKind::StateChanged {
            from: TaskState::Running,
            to: TaskState::Waiting,
            ..
        }
    ));
}

#[tokio::test]
async fn acknowledge_with_reply_stores_the_reply_and_the_snapshot_exchange_shows_its_last_line() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(project, "please fix the build".to_owned())
        .await
        .unwrap();

    writer
        .acknowledge_inbox_message_with_reply(
            message.id,
            Some("Details.\n\nThe crew has it under way.  ".to_owned()),
        )
        .await
        .unwrap();

    let exchange = fixture
        .store
        .reader()
        .unwrap()
        .snapshot()
        .unwrap()
        .exchange
        .unwrap();
    assert_eq!(exchange.message_id, message.id);
    assert_eq!(exchange.project_id, project);
    assert_eq!(exchange.text, "please fix the build");
    assert!(exchange.handled_at_ms.is_some());
    assert_eq!(
        exchange.reply.as_deref(),
        Some("The crew has it under way.")
    );

    let stored: Option<String> = fixture
        .raw()
        .query_row(
            "SELECT reply FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        stored.as_deref(),
        Some("Details.\n\nThe crew has it under way.")
    );
}

#[tokio::test]
async fn a_pending_exchange_has_no_handled_time_and_no_reply() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(project, "hello".to_owned())
        .await
        .unwrap();

    let exchange = fixture
        .store
        .reader()
        .unwrap()
        .snapshot()
        .unwrap()
        .exchange
        .unwrap();
    assert_eq!(exchange.message_id, message.id);
    assert_eq!(exchange.handled_at_ms, None);
    assert_eq!(exchange.reply, None);
    assert_eq!(exchange.sent_at_ms, message.created_at_ms);
}

#[tokio::test]
async fn a_removed_projects_message_is_not_the_snapshot_exchange() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let active = writer
        .create_project("active", "/repos/active")
        .await
        .unwrap();
    let removed = writer
        .create_project("removed", "/repos/removed")
        .await
        .unwrap();
    let active_message = writer
        .post_user_message(active.id, "active work".to_owned())
        .await
        .unwrap();
    writer
        .post_user_message(removed.id, "removed work".to_owned())
        .await
        .unwrap();

    writer.remove_project(removed.id).await.unwrap();

    let exchange = fixture
        .store
        .reader()
        .unwrap()
        .snapshot()
        .unwrap()
        .exchange
        .unwrap();
    assert_eq!(exchange.message_id, active_message.id);
    assert_eq!(exchange.project_id, active.id);
    assert_eq!(exchange.text, "active work");
}

#[tokio::test]
async fn the_conversation_lists_recent_messages_and_cards_oldest_first() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let first = writer
        .post_user_message(task.project_id, "first ask".to_owned())
        .await
        .unwrap();
    writer
        .acknowledge_inbox_message_with_reply(first.id, Some("On it.".to_owned()))
        .await
        .unwrap();
    let second = writer
        .post_user_message(task.project_id, "second ask".to_owned())
        .await
        .unwrap();
    let note = writer
        .emit_card(task.id, "Note", "<p>hi</p>", CardShape::Note)
        .await
        .unwrap();
    let choice = writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["yes", "no"]))
        .await
        .unwrap();
    writer.acknowledge_note(note.id).await.unwrap();
    writer
        .answer_decision(choice.id, "yes", None)
        .await
        .unwrap();
    let open = writer
        .emit_card(task.id, "Open", "<p>?</p>", decision(&["yes"]))
        .await
        .unwrap();
    let other = writer
        .create_project("other", "/repos/other")
        .await
        .unwrap();
    let hidden = writer.create_task(other.id, "Hidden", "").await.unwrap();
    writer
        .post_user_message(other.id, "hidden ask".to_owned())
        .await
        .unwrap();
    writer
        .emit_card(hidden.id, "Hidden", "<p>?</p>", CardShape::Note)
        .await
        .unwrap();
    writer
        .transition_task(hidden.id, TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(other.id).await.unwrap();

    let reader = fixture.store.reader().unwrap();
    let conversation = reader.conversation(100).unwrap();
    let texts: Vec<_> = conversation
        .messages
        .iter()
        .map(|message| message.text.as_str())
        .collect();
    assert_eq!(texts, ["first ask", "second ask"]);
    assert_eq!(conversation.messages[0].reply.as_deref(), Some("On it."));
    assert_eq!(conversation.messages[1].message_id, second.id);
    let cards: Vec<_> = conversation.cards.iter().map(|card| card.id).collect();
    assert_eq!(cards, [note.id, choice.id, open.id]);
    assert!(conversation.cards[0].resolved_at_ms.is_some());
    assert!(matches!(
        &conversation.cards[1].shape,
        CardShape::Decision { answer: Some(answer), .. } if answer == "yes"
    ));
    assert_eq!(conversation.cards[2].resolved_at_ms, None);
}

#[tokio::test]
async fn a_full_conversation_list_trims_the_other_list_to_its_window() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let raw = fixture.raw();
    let mut messages = Vec::new();
    for (text, at_ms) in [("early ask", 1_500), ("late ask", 3_500)] {
        let message = writer
            .post_user_message(task.project_id, text.to_owned())
            .await
            .unwrap();
        raw.execute(
            "UPDATE inbox_messages SET created_at_ms = ?1 WHERE id = ?2",
            rusqlite::params![at_ms, message.id.to_string()],
        )
        .unwrap();
        messages.push(message.id);
    }
    let mut cards = Vec::new();
    for at_ms in [1_000, 2_000, 3_000, 4_000] {
        let card = writer
            .emit_card(task.id, "Note", "<p>hi</p>", CardShape::Note)
            .await
            .unwrap();
        raw.execute(
            "UPDATE cards SET created_at_ms = ?1 WHERE id = ?2",
            rusqlite::params![at_ms, card.id.to_string()],
        )
        .unwrap();
        cards.push(card.id);
    }
    let reader = fixture.store.reader().unwrap();

    let windowed = reader.conversation(2).unwrap();
    let message_ids: Vec<_> = windowed.messages.iter().map(|m| m.message_id).collect();
    assert_eq!(message_ids, [messages[1]]);
    let card_ids: Vec<_> = windowed.cards.iter().map(|card| card.id).collect();
    assert_eq!(card_ids, [cards[2], cards[3]]);

    let whole = reader.conversation(10).unwrap();
    assert_eq!(whole.messages.len(), 2);
    assert_eq!(whole.cards.len(), 4);
}

#[tokio::test]
async fn acknowledge_with_reply_is_idempotent_and_blank_replies_become_null() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(project, "work".to_owned())
        .await
        .unwrap();
    writer
        .acknowledge_inbox_message_with_reply(message.id, Some("  \n ".to_owned()))
        .await
        .unwrap();
    writer
        .acknowledge_inbox_message_with_reply(message.id, Some("overwritten".to_owned()))
        .await
        .unwrap();

    let stored: Option<String> = fixture
        .raw()
        .query_row(
            "SELECT reply FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, None);
    let exchange = fixture
        .store
        .reader()
        .unwrap()
        .snapshot()
        .unwrap()
        .exchange
        .unwrap();
    assert_eq!(exchange.reply, None);
    assert!(exchange.handled_at_ms.is_some());
}

#[tokio::test]
async fn acknowledge_with_reply_does_not_store_text_on_a_crew_report() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let session = recorded_session(&fixture, &task).await;
    let writer = fixture.store.writer();
    let message = writer
        .post_crew_report(
            InboxRecipient::Assistant,
            session.id,
            "a long report".to_owned(),
        )
        .await
        .unwrap();

    writer
        .acknowledge_inbox_message_with_reply(message.id, Some("the assistant replied".to_owned()))
        .await
        .unwrap();

    let stored: Option<String> = fixture
        .raw()
        .query_row(
            "SELECT reply FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, None);
}

#[tokio::test]
async fn cards_read_back_who_posted_them() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let assistant_card = writer
        .post_assistant_card(task.id, "Assistant", "<p>m</p>", CardShape::Note)
        .await
        .unwrap();
    let (crew_card, _) = writer
        .post_session_card(session.id, "Crew", "<p>c</p>", CardShape::Note)
        .await
        .unwrap();
    let app_card = writer
        .emit_card(task.id, "App", "<p>a</p>", CardShape::Note)
        .await
        .unwrap();

    let raw = fixture.raw();
    let poster_of = |id: CardId| {
        raw.query_row(
            "SELECT posted_by FROM cards WHERE id = ?1",
            [id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    assert_eq!(poster_of(assistant_card.id), "assistant");
    assert_eq!(poster_of(crew_card.id), "crewmate");
    assert_eq!(poster_of(app_card.id), "app");
}

#[tokio::test]
async fn a_decision_card_makes_a_running_task_wait_until_it_is_answered() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();

    let card = writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );

    writer.answer_decision(card.id, "a", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    let changes = state_changes(&reader.events(task.id).unwrap());
    assert_eq!(
        changes[changes.len() - 2..],
        [
            (TaskState::Running, TaskState::Waiting),
            (TaskState::Waiting, TaskState::Running)
        ]
    );
}

#[tokio::test]
async fn a_decision_card_on_a_queued_task_returns_it_to_queued_when_answered() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();

    let card = writer
        .post_assistant_card(task.id, "Which way?", "<p>?</p>", decision(&["a", "b"]))
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );

    writer.answer_decision(card.id, "b", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Queued
    );
}

#[tokio::test]
async fn a_queued_task_that_gained_a_live_session_while_waiting_resumes_as_running() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let card = writer
        .post_assistant_card(task.id, "Which way?", "<p>?</p>", decision(&["a", "b"]))
        .await
        .unwrap();
    recorded_session(&fixture, &task).await;

    writer.answer_decision(card.id, "a", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
}

#[tokio::test]
async fn a_task_waits_until_its_last_open_decision_is_answered_or_expired() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let first = writer
        .emit_card(task.id, "One", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();
    let second = writer
        .emit_card(task.id, "Two", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();

    writer.answer_decision(first.id, "a", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );

    writer
        .expire_decision(second.id, "no longer needed".to_owned())
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
}

#[tokio::test]
async fn a_note_never_makes_a_task_wait_or_holds_it_waiting() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();

    let note = writer
        .emit_card(task.id, "FYI", "<p>fyi</p>", CardShape::Note)
        .await
        .unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );

    let decision_card = writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();
    writer
        .answer_decision(decision_card.id, "a", None)
        .await
        .unwrap();
    assert!(
        reader
            .card(note.id)
            .unwrap()
            .unwrap()
            .resolved_at_ms
            .is_none()
    );
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
}

#[tokio::test]
async fn a_running_report_keeps_a_task_waiting_while_a_decision_is_open() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let session = recorded_session(&fixture, &task).await;
    let card = writer
        .emit_card(task.id, "Pick", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();

    let (reported, message) = writer
        .report_session_status(session.id, TaskState::Running, "still going".to_owned())
        .await
        .unwrap();

    assert_eq!(reported.state, TaskState::Waiting);
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    assert_eq!(
        message.body,
        InboxMessageBody::StatusReported {
            session_id: session.id,
            state: TaskState::Running,
            reason: "still going".to_owned(),
        }
    );
    assert!(matches!(
        reader.events(task.id).unwrap().last().unwrap().kind,
        TaskEventKind::StatusReported {
            state: TaskState::Running,
            ..
        }
    ));

    writer.answer_decision(card.id, "a", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
}

#[tokio::test]
async fn a_direct_transition_cannot_take_a_task_out_of_waiting_while_a_decision_is_open() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    writer
        .post_assistant_card(task.id, "Which way?", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();
    let events_before = reader.events(task.id).unwrap();

    for to in [TaskState::Running, TaskState::Queued] {
        let err = writer.transition_task(task.id, to, None).await.unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
    }
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    assert_eq!(reader.events(task.id).unwrap(), events_before);

    let cancelled = writer
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .unwrap();
    assert_eq!(cancelled.state, TaskState::Cancelled);
}

#[tokio::test]
async fn recording_a_session_starts_a_task_that_returned_to_queued() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let card = writer
        .post_assistant_card(task.id, "Which way?", "<p>?</p>", decision(&["a"]))
        .await
        .unwrap();
    writer.answer_decision(card.id, "a", None).await.unwrap();
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .task(task.id)
            .unwrap()
            .unwrap()
            .state,
        TaskState::Queued
    );

    let session = recorded_session(&fixture, &task).await;

    let reader = fixture.store.reader().unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    let events = reader.events(task.id).unwrap();
    assert_eq!(
        events[events.len() - 2..]
            .iter()
            .map(|event| event.kind.clone())
            .collect::<Vec<_>>(),
        [
            TaskEventKind::SessionRecorded {
                session_id: session.id,
            },
            TaskEventKind::StateChanged {
                from: TaskState::Queued,
                to: TaskState::Running,
                reason: Some("crew session started".to_owned()),
            },
        ]
    );
}

#[tokio::test]
async fn recording_a_session_for_a_finished_task_is_refused() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    for state in [TaskState::Done, TaskState::Failed, TaskState::Cancelled] {
        let task = fixture.task_in(state).await;
        let err = writer
            .record_session(
                NewAgentSession {
                    id: AgentSessionId::new(),
                    task_id: task.id,
                    agent: AgentKind::Devin,
                    model: Some("model".to_owned()),
                    mode: None,
                    acp_session_id: format!("acp-{state}"),
                    worktree_path: None,
                    role: SessionRole::Builder,
                    worker_location: crewdeck_types::WorkerLocation::Local,
                },
                "opening prompt".to_owned(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err}");
        assert!(
            fixture
                .store
                .reader()
                .unwrap()
                .sessions(task.id)
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn migration_from_version_nine_waits_on_open_decisions_and_restores_the_prior_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in [
            include_str!("../migrations/0001_initial.sql"),
            include_str!("../migrations/0002_inbox.sql"),
            include_str!("../migrations/0003_ui.sql"),
            include_str!("../migrations/0004_crew_sessions.sql"),
            include_str!("../migrations/0005_decision_expiry.sql"),
            include_str!("../migrations/0006_settings.sql"),
            include_str!("../migrations/0007_first_mate.sql"),
            include_str!("../migrations/0008_first_mate_cards.sql"),
            include_str!("../migrations/0009_first_mate_reply.sql"),
        ] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 9).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 1000);
             INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms, number) VALUES
                ('01960000-0000-7000-8000-000000000002', '01960000-0000-7000-8000-000000000001', 'queued decision', '', 'queued', 1000, 1000, 1),
                ('01960000-0000-7000-8000-000000000003', '01960000-0000-7000-8000-000000000001', 'running permission', '', 'running', 1000, 1000, 2),
                ('01960000-0000-7000-8000-000000000004', '01960000-0000-7000-8000-000000000001', 'note only', '', 'running', 1000, 1000, 3),
                ('01960000-0000-7000-8000-000000000008', '01960000-0000-7000-8000-000000000001', 'running held by note', '', 'waiting', 1000, 1000, 4),
                ('01960000-0000-7000-8000-000000000009', '01960000-0000-7000-8000-000000000001', 'queued held by note', '', 'waiting', 1000, 1000, 5),
                ('01960000-0000-7000-8000-000000000010', '01960000-0000-7000-8000-000000000001', 'unrecorded waiting', '', 'waiting', 1000, 1000, 6);
             INSERT INTO cards (id, task_id, title, body_html, kind, options, answer, created_at_ms, posted_by) VALUES
                ('01960000-0000-7000-8000-000000000005', '01960000-0000-7000-8000-000000000002', 'Pick', '<p>?</p>', 'decision', '[{\"id\":\"a\",\"label\":\"A\",\"recommended\":false}]', NULL, 1000, 'first_mate'),
                ('01960000-0000-7000-8000-000000000006', '01960000-0000-7000-8000-000000000003', 'Allow', '<p>?</p>', 'decision', '[{\"id\":\"allow\",\"label\":\"Allow\",\"recommended\":false}]', NULL, 1000, 'permission'),
                ('01960000-0000-7000-8000-000000000007', '01960000-0000-7000-8000-000000000004', 'FYI', '<p>fyi</p>', 'note', NULL, NULL, 1000, 'app'),
                ('01960000-0000-7000-8000-000000000011', '01960000-0000-7000-8000-000000000008', 'Progress note', '<p>note</p>', 'note', NULL, NULL, 1000, 'crewmate'),
                ('01960000-0000-7000-8000-000000000012', '01960000-0000-7000-8000-000000000010', 'Old note', '<p>note</p>', 'note', NULL, NULL, 1000, 'crewmate');
             INSERT INTO task_events (task_id, at_ms, body) VALUES
                ('01960000-0000-7000-8000-000000000008', 1100, '{\"type\":\"stateChanged\",\"from\":\"running\",\"to\":\"waiting\",\"reason\":\"waiting for the report\"}'),
                ('01960000-0000-7000-8000-000000000009', 1100, '{\"type\":\"stateChanged\",\"from\":\"queued\",\"to\":\"waiting\",\"reason\":\"waiting for the report\"}');",
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let queued_id: TaskId = "01960000-0000-7000-8000-000000000002".parse().unwrap();
    let running_id: TaskId = "01960000-0000-7000-8000-000000000003".parse().unwrap();
    let note_id: TaskId = "01960000-0000-7000-8000-000000000004".parse().unwrap();
    let running_held_id: TaskId = "01960000-0000-7000-8000-000000000008".parse().unwrap();
    let queued_held_id: TaskId = "01960000-0000-7000-8000-000000000009".parse().unwrap();
    let unrecorded_id: TaskId = "01960000-0000-7000-8000-000000000010".parse().unwrap();
    let queued_card: CardId = "01960000-0000-7000-8000-000000000005".parse().unwrap();
    let running_card: CardId = "01960000-0000-7000-8000-000000000006".parse().unwrap();
    let task = |id: TaskId| reader.task(id).unwrap().unwrap();
    assert_eq!(task(queued_id).state, TaskState::Waiting);
    assert_eq!(task(running_id).state, TaskState::Waiting);
    assert_eq!(task(note_id).state, TaskState::Running);
    assert_eq!(task(running_held_id).state, TaskState::Running);
    assert_eq!(task(queued_held_id).state, TaskState::Queued);
    assert_eq!(task(unrecorded_id).state, TaskState::Running);
    assert!(task(queued_id).updated_at_ms > 1000);
    assert!(task(running_id).updated_at_ms > 1000);
    assert!(task(running_held_id).updated_at_ms > 1000);
    assert!(task(queued_held_id).updated_at_ms > 1000);
    assert!(task(unrecorded_id).updated_at_ms > 1000);
    assert_eq!(task(note_id).updated_at_ms, 1000);
    for (id, from) in [
        (queued_id, TaskState::Queued),
        (running_id, TaskState::Running),
    ] {
        let events = reader.events(id).unwrap();
        assert_eq!(state_changes(&events), [(from, TaskState::Waiting)]);
        assert!(events.iter().any(|event| match &event.kind {
            TaskEventKind::StateChanged {
                from: event_from,
                to,
                reason,
            } => {
                *event_from == from
                    && *to == TaskState::Waiting
                    && reason.as_deref() == Some("a decision card is open")
            }
            _ => false,
        }));
    }
    assert!(reader.events(note_id).unwrap().is_empty());
    for (id, before, after) in [
        (running_held_id, TaskState::Running, TaskState::Running),
        (queued_held_id, TaskState::Queued, TaskState::Queued),
        (unrecorded_id, TaskState::Waiting, TaskState::Running),
    ] {
        let events = reader.events(id).unwrap();
        let mut expected = vec![];
        if before != TaskState::Waiting {
            expected.push((before, TaskState::Waiting));
        }
        expected.push((TaskState::Waiting, after));
        assert_eq!(state_changes(&events), expected);
        assert_eq!(
            events.last().unwrap().kind,
            TaskEventKind::StateChanged {
                from: TaskState::Waiting,
                to: after,
                reason: None,
            }
        );
    }

    let writer = store.writer();
    writer
        .answer_decision(queued_card, "a", None)
        .await
        .unwrap();
    writer
        .answer_decision(running_card, "allow", None)
        .await
        .unwrap();
    assert_eq!(task(queued_id).state, TaskState::Queued);
    assert_eq!(task(running_id).state, TaskState::Running);
    assert_eq!(task(note_id).state, TaskState::Running);
    assert_eq!(task(running_held_id).state, TaskState::Running);
    assert_eq!(task(queued_held_id).state, TaskState::Queued);
    assert_eq!(task(unrecorded_id).state, TaskState::Running);
    store.close().await;
}

#[tokio::test]
async fn card_purpose_follows_the_insert_path() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let task = fixture.task_in(TaskState::Running).await;
    let plain = writer
        .emit_card(task.id, "Plain", "body", decision(&["yes"]))
        .await
        .unwrap();
    let note = writer
        .emit_card(task.id, "Note", "body", CardShape::Note)
        .await
        .unwrap();
    let pull_request = writer
        .emit_pull_request_merge_card(
            task.id,
            "Merge pull request",
            "body",
            decision(&["merge", "decline"]),
            crewdeck_store::PullRequestCardDetails {
                url: "https://example.test/pr/1".to_owned(),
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
            decision(&["land", "discard"]),
            LocalMergeCardDetails {
                branch: "task".to_owned(),
                base: "main".to_owned(),
                base_head: "base".to_owned(),
                head: "head".to_owned(),
            },
        )
        .await
        .unwrap();
    let session = recorded_session(&fixture, &task).await;
    let (permission, _) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Permission",
            "body",
            vec![DecisionOption {
                id: "allow".to_owned(),
                label: "Allow once".to_owned(),
                recommended: false,
            }],
        )
        .await
        .unwrap();

    assert_eq!(plain.purpose, CardPurpose::Decision);
    assert_eq!(note.purpose, CardPurpose::Note);
    assert_eq!(pull_request.purpose, CardPurpose::Merge);
    assert_eq!(local.purpose, CardPurpose::Merge);
    assert_eq!(permission.purpose, CardPurpose::Permission);

    let reader = fixture.store.reader().unwrap();
    for (card, purpose) in [
        (plain, CardPurpose::Decision),
        (note, CardPurpose::Note),
        (pull_request, CardPurpose::Merge),
        (local, CardPurpose::Merge),
        (permission, CardPurpose::Permission),
    ] {
        assert_eq!(reader.card(card.id).unwrap().unwrap().purpose, purpose);
    }
}

fn test_session(task_id: TaskId, role: SessionRole, acp: &str) -> NewAgentSession {
    NewAgentSession {
        id: AgentSessionId::new(),
        task_id,
        agent: AgentKind::Devin,
        model: Some(match role {
            SessionRole::Builder => "swe-2-1-medium".to_owned(),
            SessionRole::Reviewer => "opus".to_owned(),
        }),
        mode: None,
        acp_session_id: acp.to_owned(),
        worktree_path: None,
        role,
        worker_location: crewdeck_types::WorkerLocation::Local,
    }
}

fn test_request(head: &str) -> ReviewRequest {
    ReviewRequest {
        head: head.to_owned(),
        base: "base".to_owned(),
        builder_model: Some("swe-2-1-medium".to_owned()),
        reviewer_model: "opus".to_owned(),
    }
}

#[tokio::test]
async fn migration_from_version_11_backfills_card_purposes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let conn = Connection::open(&path).unwrap();
    for migration in [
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
    ] {
        conn.execute_batch(migration).unwrap();
    }
    conn.pragma_update(None, "user_version", 11).unwrap();
    conn.execute_batch(
        r#"INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES ('00000000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 10);
         INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms) VALUES ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001', 'task', 'brief', 'running', 1, 10, 10);
         INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms, posted_by) VALUES
             ('00000000-0000-7000-8000-000000000011', '00000000-0000-7000-8000-000000000002', 'Plain', '', 'decision', '[{"id":"yes","label":"Yes","recommended":false}]', 10, 'app'),
             ('00000000-0000-7000-8000-000000000012', '00000000-0000-7000-8000-000000000002', 'Note', '', 'note', NULL, 10, 'app'),
             ('00000000-0000-7000-8000-000000000013', '00000000-0000-7000-8000-000000000002', 'Permission', '', 'decision', '[{"id":"allow","label":"Allow","recommended":false}]', 10, 'permission'),
             ('00000000-0000-7000-8000-000000000014', '00000000-0000-7000-8000-000000000002', 'Pull merge', '', 'decision', '[{"id":"merge","label":"Merge","recommended":false}]', 10, 'app'),
             ('00000000-0000-7000-8000-000000000015', '00000000-0000-7000-8000-000000000002', 'Local merge', '', 'decision', '[{"id":"land","label":"Land","recommended":false}]', 10, 'first_mate');
         INSERT INTO task_events (task_id, at_ms, body) VALUES
             ('00000000-0000-7000-8000-000000000002', 10, '{"type":"pullRequestMergeCardPosted","cardId":"00000000-0000-7000-8000-000000000014","url":"https://example.test/pr/1","head":"aaaa"}'),
             ('00000000-0000-7000-8000-000000000002', 10, '{"type":"localMergeCardPosted","cardId":"00000000-0000-7000-8000-000000000015","branch":"task","base":"main","baseHead":"bbbb","head":"aaaa"}');"#
    )
    .unwrap();
    drop(conn);

    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    for (id, purpose) in [
        (
            "00000000-0000-7000-8000-000000000011",
            CardPurpose::Decision,
        ),
        ("00000000-0000-7000-8000-000000000012", CardPurpose::Note),
        (
            "00000000-0000-7000-8000-000000000013",
            CardPurpose::Permission,
        ),
        ("00000000-0000-7000-8000-000000000014", CardPurpose::Merge),
        ("00000000-0000-7000-8000-000000000015", CardPurpose::Merge),
    ] {
        assert_eq!(
            reader.card(id.parse().unwrap()).unwrap().unwrap().purpose,
            purpose,
            "{id}"
        );
    }
}

#[tokio::test]
async fn record_session_posts_the_opening_prompt_in_the_same_transaction() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "do the work".to_owned(),
        )
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let messages = reader
        .unacknowledged_inbox_messages(&InboxRecipient::CrewSession {
            session_id: session.id,
        })
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert!(
        matches!(&messages[0].body, InboxMessageBody::UserText { text, .. } if text == "do the work"),
        "{:?}",
        messages[0].body
    );
    assert_eq!(messages[0].delivery_attempts, 0);
    assert!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::SessionRecorded { .. }))
    );
}

#[tokio::test]
async fn record_session_resumed_appends_the_event_only_for_active_sessions() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Queued).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("model".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "do the work".to_owned(),
        )
        .await
        .unwrap();
    writer.record_session_resumed(session.id).await.unwrap();
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::SessionResumed { .. })),
        "{events:?}"
    );
    writer
        .set_session_state(session.id, SessionState::Dead, None)
        .await
        .unwrap();
    let error = writer.record_session_resumed(session.id).await.unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
}

#[tokio::test]
async fn return_inbox_delivery_keeps_one_attempt_and_leaves_acknowledged_messages() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer.post_user_message(project, "hello").await.unwrap();
    for _ in 0..3 {
        writer.start_inbox_delivery(message.id).await.unwrap();
    }
    for expected in [2, 1, 1] {
        let returned = writer.return_inbox_delivery(message.id).await.unwrap();
        assert_eq!(returned.delivery_attempts, expected);
    }
    writer.start_inbox_delivery(message.id).await.unwrap();
    writer.acknowledge_inbox_message(message.id).await.unwrap();
    let after_ack = writer.return_inbox_delivery(message.id).await.unwrap();
    assert_eq!(after_ack.delivery_attempts, 2);
}

#[tokio::test]
async fn start_inbox_delivery_counts_attempts_until_acknowledged() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer.post_user_message(project, "hello").await.unwrap();
    let first = writer.start_inbox_delivery(message.id).await.unwrap();
    assert_eq!(first.delivery_attempts, 1);
    let second = writer.start_inbox_delivery(message.id).await.unwrap();
    assert_eq!(second.delivery_attempts, 2);
    writer.acknowledge_inbox_message(message.id).await.unwrap();
    let after_ack = writer.start_inbox_delivery(message.id).await.unwrap();
    assert_eq!(after_ack.delivery_attempts, 2);
    let stored = fixture
        .store
        .reader()
        .unwrap()
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .unwrap();
    assert!(stored.is_none());
}

#[tokio::test]
async fn assistant_failure_reports_commit_their_cards_and_acknowledgement_once() {
    let fixture = Fixture::new();
    let project = fixture.project().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(project, "build the impossible".to_owned())
        .await
        .unwrap();
    let cards = writer
        .report_unhandled_assistant_message(
            message.id,
            "The assistant could not handle this request",
            "<p>failed</p>",
            "never finished",
        )
        .await
        .unwrap();
    assert_eq!(cards.len(), 1);
    let reader = fixture.store.reader().unwrap();
    let tasks = reader.tasks_from_message(message.id).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].state, TaskState::Cancelled);
    assert_eq!(tasks[0].title, "build the impossible");
    let acknowledged: Option<i64> = fixture
        .raw()
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(acknowledged.is_some());

    let again = writer
        .report_unhandled_assistant_message(
            message.id,
            "The assistant could not handle this request",
            "<p>failed</p>",
            "never finished",
        )
        .await
        .unwrap();
    assert!(again.is_empty());
    assert_eq!(reader.cards(tasks[0].id).unwrap().len(), 1);

    let interrupted_message = writer
        .post_user_message(project, "try again".to_owned())
        .await
        .unwrap();
    let other = fixture.task_in(TaskState::Running).await;
    let first = writer
        .report_interrupted_assistant_message(
            interrupted_message.id,
            vec![other.id],
            "The assistant stopped after starting this work",
            "<p>interrupted</p>",
        )
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    let second = writer
        .report_interrupted_assistant_message(
            interrupted_message.id,
            vec![other.id],
            "The assistant stopped after starting this work",
            "<p>interrupted</p>",
        )
        .await
        .unwrap();
    assert!(second.is_empty());
    assert_eq!(
        reader
            .cards(other.id)
            .unwrap()
            .iter()
            .filter(|card| card.title == "The assistant stopped after starting this work")
            .count(),
        1
    );
}

#[tokio::test]
async fn failure_reports_include_tasks_from_durable_assistant_actions() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(task.project_id, "steer the existing work".to_owned())
        .await
        .unwrap();
    let action = AssistantAction {
        message_id: message.id,
        task_id: task.id,
        action: serde_json::json!({
            "type": "steeredCrewmate"
        }),
        confirmed: true,
    };
    writer
        .record_assistant_action(action.clone())
        .await
        .unwrap();

    let cards = writer
        .report_unhandled_assistant_message(
            message.id,
            "The assistant could not handle this request",
            "<p>failed</p>",
            "never finished",
        )
        .await
        .unwrap();

    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].task_id, task.id);
    let reader = fixture.store.reader().unwrap();
    assert!(reader.tasks_from_message(message.id).unwrap().is_empty());
    assert_eq!(reader.tasks(task.project_id).unwrap().len(), 1);

    let interrupted_message = writer
        .post_user_message(task.project_id, "continue the existing work".to_owned())
        .await
        .unwrap();
    let mut interrupted_action = action.clone();
    interrupted_action.message_id = interrupted_message.id;
    writer
        .record_assistant_action(interrupted_action)
        .await
        .unwrap();

    let cards = writer
        .report_interrupted_assistant_message(
            interrupted_message.id,
            Vec::new(),
            "The assistant stopped after starting this work",
            "<p>interrupted</p>",
        )
        .await
        .unwrap();

    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].task_id, task.id);
    assert_eq!(
        reader
            .cards(task.id)
            .unwrap()
            .iter()
            .filter(|card| card.title == "The assistant stopped after starting this work")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_session_stop_expires_its_permission_cards_in_the_same_write() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let session = recorded_session(&fixture, &task).await;
    let writer = fixture.store.writer();
    let (card, permission_message) = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Allow the command?",
            "<p>?</p>",
            vec![DecisionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                recommended: false,
            }],
        )
        .await
        .unwrap();

    writer
        .set_session_state(session.id, SessionState::Dead, Some("stopped".to_owned()))
        .await
        .unwrap();

    let stored = fixture
        .store
        .reader()
        .unwrap()
        .card(card.id)
        .unwrap()
        .unwrap();
    assert!(matches!(
        stored.shape,
        CardShape::Decision {
            expired_at_ms: Some(_),
            ..
        }
    ));
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::DecisionExpired { card_id, reason }
            if *card_id == card.id && reason.contains("crewmate stopped")
    )));
    let acknowledged: Option<i64> = fixture
        .raw()
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [permission_message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(acknowledged.is_some());
    let error = writer
        .request_permission_card(
            session.id,
            CardId::new(),
            "Allow another command?",
            "<p>?</p>",
            vec![DecisionOption {
                id: "allow".to_owned(),
                label: "Allow".to_owned(),
                recommended: false,
            }],
        )
        .await
        .expect_err("a dead session cannot open a permission wait");
    assert!(matches!(error, Error::Invalid(_)), "{error}");
}

#[tokio::test]
async fn assistant_actions_roundtrip_and_share_the_card_write_transaction() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message(task.project_id, "fix it".to_owned())
        .await
        .unwrap();
    let action = AssistantAction {
        message_id: message.id,
        task_id: task.id,
        action: serde_json::json!({
            "type": "postedCard",
            "title": "Pick a color"
        }),
        confirmed: true,
    };
    let card = writer
        .post_assistant_card_with_action(
            task.id,
            "Pick a color",
            "<p>which one</p>",
            CardShape::Note,
            Some(action.clone()),
        )
        .await
        .unwrap();

    let actions = fixture
        .store
        .reader()
        .unwrap()
        .assistant_actions(message.id)
        .unwrap();
    assert_eq!(actions, vec![action.clone()]);
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .card(card.id)
            .unwrap()
            .is_some()
    );

    let other = fixture.task_in(TaskState::Running).await;
    let mismatched = AssistantAction {
        message_id: message.id,
        task_id: other.id,
        action: serde_json::json!({
            "type": "postedCard",
            "title": "Must not appear"
        }),
        confirmed: true,
    };
    let error = writer
        .post_assistant_card_with_action(
            task.id,
            "Must not appear",
            "<p>no</p>",
            CardShape::Note,
            Some(mismatched),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .cards(task.id)
            .unwrap()
            .iter()
            .all(|card| card.title != "Must not appear"),
        "the card write rolled back with the action journal"
    );

    let mut uncertain = action.clone();
    uncertain.confirmed = false;
    writer.record_assistant_action(uncertain).await.unwrap();
    let actions = fixture
        .store
        .reader()
        .unwrap()
        .assistant_actions(message.id)
        .unwrap();
    assert_eq!(actions.len(), 1);
    assert!(!actions[0].confirmed);
    writer
        .record_assistant_action(action.clone())
        .await
        .unwrap();
    let actions = fixture
        .store
        .reader()
        .unwrap()
        .assistant_actions(message.id)
        .unwrap();
    assert_eq!(actions, vec![action]);
}

#[tokio::test]
async fn assistant_session_roundtrips_and_updates() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .assistant_session()
            .unwrap()
            .is_none()
    );
    writer
        .record_assistant_session(AgentKind::Devin, "acp-assistant-1".to_owned())
        .await
        .unwrap();
    let stored = fixture
        .store
        .reader()
        .unwrap()
        .assistant_session()
        .unwrap()
        .unwrap();
    assert_eq!(stored.agent, AgentKind::Devin);
    assert_eq!(stored.acp_session_id, "acp-assistant-1");
    assert!(!stored.first_prompt_done);
    let activity = fixture.store.reader().unwrap().snapshot().unwrap().activity;
    assert!(activity.iter().any(|event| {
        event.task_id.is_none() && matches!(event.kind, TaskEventKind::AssistantSessionStartedFresh)
    }));
    writer.record_assistant_prompt_done().await.unwrap();
    let stored = fixture
        .store
        .reader()
        .unwrap()
        .assistant_session()
        .unwrap()
        .unwrap();
    assert!(stored.first_prompt_done);
    writer
        .record_assistant_session(AgentKind::Devin, "acp-assistant-2".to_owned())
        .await
        .unwrap();
    let stored = fixture
        .store
        .reader()
        .unwrap()
        .assistant_session()
        .unwrap()
        .unwrap();
    assert_eq!(stored.agent, AgentKind::Devin);
    assert_eq!(stored.acp_session_id, "acp-assistant-2");
    assert!(!stored.first_prompt_done);
}

#[tokio::test]
async fn a_damaged_database_is_reported_at_open_and_left_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let store = Store::open(&path).unwrap();
        let writer = store.writer();
        let project = writer.create_project("demo", "/repos/demo").await.unwrap();
        for index in 0..5 {
            writer
                .create_task(project.id, format!("task {index}"), "brief")
                .await
                .unwrap();
        }
        store.close().await;
    }
    assert!(
        !dir.path().join("crewdeck.db-wal").exists(),
        "wal file should be checkpointed away"
    );
    let length = std::fs::metadata(&path).unwrap().len();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(length / 2).unwrap();
    drop(file);
    let before = std::fs::read(&path).unwrap();
    let error = Store::open(&path).unwrap_err();
    let message = match error {
        Error::Corrupt(message) => message,
        other => panic!("expected Error::Corrupt, got {other}"),
    };
    assert!(
        message.contains(&path.display().to_string()),
        "message should name the database path: {message}"
    );
    assert!(message.contains("damaged"), "{message}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "file was modified");
}

#[tokio::test]
async fn project_care_and_reviewer_model_settings_round_trip() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    assert_eq!(project.care, CareLevel::Default);
    assert_eq!(project.reviewer_model, None);

    let project = writer
        .set_project_care(project.id, CareLevel::Quick)
        .await
        .unwrap();
    assert_eq!(project.care, CareLevel::Quick);
    let project = writer
        .set_project_reviewer_model(project.id, Some("  opus  ".to_owned()))
        .await
        .unwrap();
    assert_eq!(project.reviewer_model.as_deref(), Some("opus"));
    let project = writer
        .set_project_reviewer_model(project.id, Some("   ".to_owned()))
        .await
        .unwrap();
    assert_eq!(project.reviewer_model, None);
    let project = writer
        .set_project_reviewer_model(project.id, Some(" swe-2 ".to_owned()))
        .await
        .unwrap();
    assert_eq!(project.reviewer_model.as_deref(), Some("swe-2"));
    let project = writer
        .set_project_reviewer_model(project.id, None)
        .await
        .unwrap();
    assert_eq!(project.reviewer_model, None);
    let reader = fixture.store.reader().unwrap();
    let stored = reader.project(project.id).unwrap().unwrap();
    assert_eq!(stored.care, CareLevel::Quick);
    assert_eq!(stored.reviewer_model, None);
    assert_eq!(stored.crew_agent, AgentKind::Devin);

    let project = writer
        .set_project_crew_agent(project.id, AgentKind::Claude)
        .await
        .unwrap();
    assert_eq!(project.crew_agent, AgentKind::Claude);
    let stored = reader.project(project.id).unwrap().unwrap();
    assert_eq!(stored.crew_agent, AgentKind::Claude);
    let project = writer
        .set_project_reviewer_model(project.id, Some("swe-2".to_owned()))
        .await
        .unwrap();
    assert_eq!(project.reviewer_model.as_deref(), Some("swe-2"));
    let missing = writer
        .set_project_crew_agent(ProjectId::new(), AgentKind::Codex)
        .await
        .unwrap_err();
    assert!(matches!(
        missing,
        Error::NotFound {
            kind: "project",
            ..
        }
    ));
    fixture.store.close().await;
}

#[tokio::test]
async fn project_worker_location_round_trips_and_sessions_keep_theirs() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    assert_eq!(
        project.worker_location,
        crewdeck_types::WorkerLocation::Local
    );

    let project = writer
        .set_project_worker_location(project.id, crewdeck_types::WorkerLocation::Cloud)
        .await
        .unwrap();
    assert_eq!(
        project.worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );
    let reader = fixture.store.reader().unwrap();
    let stored = reader.project(project.id).unwrap().unwrap();
    assert_eq!(
        stored.worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );
    drop(reader);

    let error = writer
        .set_project_worker_location(ProjectId::new(), crewdeck_types::WorkerLocation::Cloud)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not found"), "{error}");

    let task = fixture.task_in(TaskState::Running).await;
    let mut session = test_session(task.id, SessionRole::Builder, "cloud-worker");
    session.worker_location = crewdeck_types::WorkerLocation::Cloud;
    let recorded = writer
        .record_session(session, "opening prompt".to_owned())
        .await
        .unwrap();
    assert_eq!(
        recorded.worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );
    let reader = fixture.store.reader().unwrap();
    let stored = reader.session(recorded.id).unwrap().unwrap();
    assert_eq!(
        stored.worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );
    drop(reader);
    fixture.store.close().await;
}

#[tokio::test]
async fn only_a_devin_project_can_use_cloud_workers() {
    use crewdeck_types::WorkerLocation;
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer
        .create_project("demo", "/repos/cloud-agent")
        .await
        .unwrap();
    writer
        .set_project_worker_location(project.id, WorkerLocation::Cloud)
        .await
        .unwrap();

    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let changed = writer
            .set_project_crew_agent(project.id, agent)
            .await
            .unwrap();
        assert_eq!(changed.worker_location, WorkerLocation::Local);
        let refused = writer
            .set_project_worker_location(project.id, WorkerLocation::Cloud)
            .await
            .unwrap_err();
        assert!(matches!(refused, Error::Invalid(_)), "{refused}");
    }

    writer
        .set_project_crew_agent(project.id, AgentKind::Devin)
        .await
        .unwrap();
    writer
        .set_project_worker_location(project.id, WorkerLocation::Cloud)
        .await
        .unwrap();
    let kept = writer
        .set_project_crew_agent(project.id, AgentKind::Devin)
        .await
        .unwrap();
    assert_eq!(kept.worker_location, WorkerLocation::Cloud);
}

#[tokio::test]
async fn migration_0021_defaults_existing_rows_to_local() {
    const BEFORE: [&str; 19] = [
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
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let connection = Connection::open(&path).unwrap();
        for (index, migration) in BEFORE.iter().enumerate() {
            connection.execute_batch(migration).unwrap();
            connection
                .pragma_update(None, "user_version", index as i64 + 1)
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO projects (id, name, repo_path, care, reviewer_model, created_at_ms) VALUES ('00000000-0000-0000-0000-000000000001', 'demo', '/repos/demo', 'default', NULL, 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms) VALUES ('00000000-0000-0000-0000-000000000002', '00000000-0000-0000-0000-000000000001', 'work', 'brief', 'running', 1, 1, 1)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, worktree_path, state, role, created_at_ms) VALUES ('00000000-0000-0000-0000-000000000003', '00000000-0000-0000-0000-000000000002', 'devin', 'model', NULL, 'acp', NULL, 'active', 'builder', 1)",
                [],
            )
            .unwrap();
        drop(connection);
    }
    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let project = reader.projects().unwrap().into_iter().next().unwrap();
    assert_eq!(
        project.worker_location,
        crewdeck_types::WorkerLocation::Local
    );
    let session = reader
        .session("00000000-0000-0000-0000-000000000003".parse().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        session.worker_location,
        crewdeck_types::WorkerLocation::Local
    );
    drop(reader);
    store.close().await;
}

#[tokio::test]
async fn builder_and_reviewer_open_sessions_are_scoped_by_role() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let builder = writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reviewer = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            test_request("0123456789abcdef"),
        )
        .await
        .unwrap();
    assert_eq!(reviewer.role, SessionRole::Reviewer);

    let conflict = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer-two"),
            test_request("0123456789abcdef"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(conflict, Error::OpenSessionExists { session_id, .. } if session_id == reviewer.id),
        "{conflict}"
    );
    let builder_conflict = writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder-two"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(builder_conflict, Error::OpenSessionExists { session_id, .. } if session_id == builder.id),
        "{builder_conflict}"
    );
    let events = fixture.store.reader().unwrap().events(task.id).unwrap();
    let requested = events.iter().find_map(|event| match &event.kind {
        TaskEventKind::ReviewRequested {
            session_id,
            request,
        } => Some((*session_id, request)),
        _ => None,
    });
    assert_eq!(requested.map(|(id, _)| id), Some(reviewer.id));
    let identities = fixture
        .store
        .reader()
        .unwrap()
        .session_model_identities(task.id)
        .unwrap();
    assert_eq!(
        identities.get(&builder.id).map(String::as_str),
        Some("swe-2-1-medium")
    );
    assert_eq!(
        identities.get(&reviewer.id).map(String::as_str),
        Some("opus")
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .task(task.id)
            .unwrap()
            .unwrap()
            .state,
        TaskState::Running
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn a_dead_reviewer_does_not_block_a_replacement() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let first = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            test_request("first-head"),
        )
        .await
        .unwrap();
    writer
        .set_session_state(first.id, SessionState::Dead, None)
        .await
        .unwrap();

    let replacement = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer-two"),
            test_request("second-head"),
        )
        .await
        .unwrap();

    assert_eq!(replacement.role, SessionRole::Reviewer);
    assert_eq!(replacement.state, SessionState::Active);
    let third = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer-three"),
            test_request("third-head"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(third, Error::OpenSessionExists { session_id, .. } if session_id == replacement.id),
        "{third}"
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn only_a_cloud_builder_can_be_recorded_without_a_model() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let mut builder = test_session(task.id, SessionRole::Builder, "builder");
    builder.model = None;
    let error = writer
        .record_session(builder.clone(), "opening prompt".to_owned())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");

    builder.worker_location = crewdeck_types::WorkerLocation::Cloud;
    let recorded = writer
        .record_session(builder, "opening prompt".to_owned())
        .await
        .unwrap();
    assert_eq!(recorded.model, crewdeck_types::UNKNOWN_MODEL);
    let reader = fixture.store.reader().unwrap();
    assert!(reader.session_model_identities(task.id).unwrap().is_empty());

    let error = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "claims-known"),
            test_request("head"),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("could not be verified"),
        "{error}"
    );
    let mut request = test_request("head");
    request.builder_model = None;
    let reviewer = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            request,
        )
        .await
        .unwrap();
    let review = writer
        .record_review(
            reviewer.id,
            ReviewVerdict::LooksGood,
            "sound".to_owned(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert!(review.builder_model_unknown);
}

#[tokio::test]
async fn a_restarted_session_keeps_the_exact_model_only_when_its_agent_reports_it_each_turn() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let (exact, reported) = ("claude-sonnet-5-5", "opus");
    for (agent, after_report, after_silence) in [
        (AgentKind::Claude, Some(exact), Some(exact)),
        (AgentKind::Devin, Some(reported), None),
        (AgentKind::Codex, Some(reported), None),
    ] {
        let task = fixture.task_in(TaskState::Running).await;
        let mut builder = test_session(task.id, SessionRole::Builder, "builder");
        builder.agent = agent;
        let id = builder.id;
        writer
            .record_session(builder, "opening prompt".to_owned())
            .await
            .unwrap();
        let identity = || {
            fixture
                .store
                .reader()
                .unwrap()
                .session_model_identities(task.id)
                .unwrap()
                .remove(&id)
        };

        writer
            .record_session_model_identity(id, exact)
            .await
            .unwrap();
        writer
            .record_loaded_model_identity(id, reported)
            .await
            .unwrap();
        assert_eq!(identity().as_deref(), after_report, "{agent} reload");

        writer
            .record_session_model_identity(id, exact)
            .await
            .unwrap();
        writer
            .replace_acp_session(id, "fresh", Some(reported.to_owned()))
            .await
            .unwrap();
        assert_eq!(identity().as_deref(), after_report, "{agent} fresh");

        writer
            .record_session_model_identity(id, exact)
            .await
            .unwrap();
        writer
            .replace_acp_session(id, "fresher", None)
            .await
            .unwrap();
        assert_eq!(identity().as_deref(), after_silence, "{agent} no report");
    }
    fixture.store.close().await;
}

#[tokio::test]
async fn a_review_request_for_the_builder_model_is_refused() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    for (builder, reviewer_model) in [
        ("opus", "opus"),
        ("opus", "claude-opus-5-5"),
        ("claude-opus-5-5", "opus"),
        ("claude-opus-5-5", "claude-opus-5-5[1m]"),
    ] {
        let mut request = test_request("head");
        request.builder_model = Some(builder.to_owned());
        request.reviewer_model = reviewer_model.to_owned();
        let mut reviewer = test_session(task.id, SessionRole::Reviewer, "reviewer");
        reviewer.model = Some(reviewer_model.to_owned());

        let error = writer
            .record_review_session(reviewer, request)
            .await
            .unwrap_err();

        assert!(
            matches!(error, Error::Invalid(ref message) if message == "review could not run: no different model available"),
            "{builder} {reviewer_model}: {error}"
        );
    }
    let reader = fixture.store.reader().unwrap();
    assert!(reader.sessions(task.id).unwrap().is_empty());
    assert!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::ReviewRequested { .. }) })
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn a_review_session_whose_model_does_not_match_the_request_is_refused() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let mut reviewer = test_session(task.id, SessionRole::Reviewer, "reviewer");
    reviewer.model = Some("gemini".to_owned());

    let error = writer
        .record_review_session(reviewer, test_request("head"))
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::Invalid(ref message) if message == "review could not run because the reviewer model identity does not match the review session"),
        "{error}"
    );
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.sessions(task.id).unwrap().len(), 1);
    assert!(
        reader
            .events(task.id)
            .unwrap()
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn record_review_appends_the_event_inbox_message_and_refuses_a_second_report() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reviewer = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            test_request("0123456789abcdef0123456789abcdef01234567"),
        )
        .await
        .unwrap();
    let before = fixture.store.reader().unwrap().last_seq().unwrap();
    let findings = vec![ReviewFinding {
        file: "src/lib.rs".to_owned(),
        line: Some(7),
        note: "this unwraps input".to_owned(),
    }];

    let review = writer
        .record_review(
            reviewer.id,
            ReviewVerdict::NeedsChanges,
            "one problem needs fixing".to_owned(),
            findings.clone(),
        )
        .await
        .unwrap();

    assert_eq!(review.head, "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(review.reviewer_model, "opus");
    assert_eq!(review.findings, findings);
    let reader = fixture.store.reader().unwrap();
    let events = reader.events(task.id).unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::Reviewed { session_id, review: stored }
            if *session_id == reviewer.id && stored.summary == "one problem needs fixing"
    )));
    let inbox = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert!(inbox.iter().any(|message| matches!(
        &message.body,
        InboxMessageBody::ReviewReported { session_id, review: stored }
            if *session_id == reviewer.id && stored.verdict == ReviewVerdict::NeedsChanges
    )));
    assert!(reader.last_seq().unwrap() > before);

    let second = writer
        .record_review(
            reviewer.id,
            ReviewVerdict::LooksGood,
            "fine".to_owned(),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(second, Error::Invalid(ref message) if message == "this review crewmate already reported its review"),
        "{second}"
    );
    assert!(
        writer
            .close_unfinished_review(
                reviewer.id,
                "the review hit its time limit".to_owned(),
                Some("timeout report must not replace the verdict".to_owned()),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        fixture
            .store
            .reader()
            .unwrap()
            .session(reviewer.id)
            .unwrap()
            .unwrap()
            .state,
        SessionState::Dead
    );
    assert!(
        !fixture
            .store
            .reader()
            .unwrap()
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
            .iter()
            .any(|message| matches!(
                &message.body,
                InboxMessageBody::CrewReport { session_id, .. } if *session_id == reviewer.id
            ))
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn record_review_requires_an_active_reviewer_and_an_unfinished_task() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let builder = writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let err = writer
        .record_review(
            builder.id,
            ReviewVerdict::LooksGood,
            "fine".to_owned(),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let reviewer = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            test_request("head"),
        )
        .await
        .unwrap();
    writer
        .set_session_state(reviewer.id, SessionState::Closed, None)
        .await
        .unwrap();
    let err = writer
        .record_review(
            reviewer.id,
            ReviewVerdict::LooksGood,
            "fine".to_owned(),
            Vec::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let done = fixture.task_in(TaskState::Done).await;
    let reviewer = test_session(done.id, SessionRole::Reviewer, "done-reviewer");
    let err = writer
        .record_review_session(reviewer, test_request("head"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::InvalidTransition { .. } | Error::Invalid(_)),
        "{err}"
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn close_unfinished_review_marks_a_reviewer_dead_after_a_completed_turn() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    writer
        .record_session(
            test_session(task.id, SessionRole::Builder, "builder"),
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let reviewer = writer
        .record_review_session(
            test_session(task.id, SessionRole::Reviewer, "reviewer"),
            test_request("head"),
        )
        .await
        .unwrap();
    let turn = writer
        .steer_session(reviewer.id, "finish the review")
        .await
        .unwrap();
    writer.acknowledge_inbox_message(turn.id).await.unwrap();

    assert!(
        writer
            .close_unfinished_review(
                reviewer.id,
                "the review hit its time limit".to_owned(),
                Some("the review did not finish".to_owned()),
            )
            .await
            .unwrap()
    );

    let reader = fixture.store.reader().unwrap();
    assert_eq!(
        reader.session(reviewer.id).unwrap().unwrap().state,
        SessionState::Dead
    );
    assert!(reader.events(task.id).unwrap().iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::SessionStateChanged {
            session_id,
            to: SessionState::Dead,
            reason: Some(reason),
            ..
        } if *session_id == reviewer.id && reason == "the review hit its time limit"
    )));
    assert!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
            .iter()
            .any(|message| matches!(
                &message.body,
                InboxMessageBody::CrewReport { session_id, report }
                    if *session_id == reviewer.id && report == "the review did not finish"
            ))
    );
    assert!(
        !writer
            .close_unfinished_review(
                reviewer.id,
                "the review hit its time limit".to_owned(),
                None,
            )
            .await
            .unwrap()
    );
    fixture.store.close().await;
}

#[tokio::test]
async fn migration_from_version_ten_keeps_project_and_session_review_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in [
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
        ] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 10).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 1000);
             INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms, number) VALUES
                ('01960000-0000-7000-8000-000000000002', '01960000-0000-7000-8000-000000000001', 'work', '', 'running', 1000, 1000, 1);
             INSERT INTO agent_sessions (id, task_id, agent, model, mode, acp_session_id, created_at_ms, worktree_path, state) VALUES
                ('01960000-0000-7000-8000-000000000003', '01960000-0000-7000-8000-000000000002', 'devin', 'swe', NULL, 'acp', 1000, NULL, 'active');",
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    let reader = store.reader().unwrap();
    let project_id: ProjectId = "01960000-0000-7000-8000-000000000001".parse().unwrap();
    let task_id: TaskId = "01960000-0000-7000-8000-000000000002".parse().unwrap();
    let project = reader.project(project_id).unwrap().unwrap();
    assert_eq!(project.care, CareLevel::Default);
    assert_eq!(project.reviewer_model, None);
    let session = &reader.sessions(task_id).unwrap()[0];
    assert_eq!(session.role, SessionRole::Builder);
    assert!(reader.session_model_identities(task_id).unwrap().is_empty());
    drop(reader);
    let error = store
        .writer()
        .record_review_session(
            test_session(task_id, SessionRole::Reviewer, "reviewer"),
            test_request("head"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Invalid(ref message) if message == "review could not run because the builder model identity could not be verified"),
        "{error}"
    );
    store.close().await;
}

#[tokio::test]
async fn migration_from_version_16_renames_the_stored_assistant_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in [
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
        ] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 16).unwrap();
        conn.execute_batch(
            r#"INSERT INTO projects (id, name, repo_path, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 1000);
             INSERT INTO tasks (id, project_id, title, brief, state, created_at_ms, updated_at_ms, number) VALUES
                ('01960000-0000-7000-8000-000000000002', '01960000-0000-7000-8000-000000000001', 'work', '', 'running', 1000, 1000, 1);
             INSERT INTO agent_sessions (id, task_id, agent, model, acp_session_id, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000003', '01960000-0000-7000-8000-000000000002', 'devin', 'swe', 'crew-acp', 1000);
             INSERT INTO inbox_messages (id, recipient_kind, recipient_session_id, body, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000004', 'first_mate', NULL, '{"type":"userText","text":"hello"}', 1000),
                ('01960000-0000-7000-8000-000000000005', 'crew_session', '01960000-0000-7000-8000-000000000003', '{"type":"userText","text":"build"}', 1000);
             INSERT INTO timers (id, recipient_kind, wake_at_ms, payload, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000006', 'first_mate', 1001, '{}', 1000);
             INSERT INTO cards (id, task_id, title, body_html, kind, options, created_at_ms, posted_by) VALUES
                ('01960000-0000-7000-8000-000000000007', '01960000-0000-7000-8000-000000000002', 'Pick', '<p>?</p>', 'decision', '[{"id":"yes","label":"Yes","recommended":false}]', 1000, 'first_mate'),
                ('01960000-0000-7000-8000-000000000008', '01960000-0000-7000-8000-000000000002', 'The first mate could not handle this', '<p>The first mate could not handle this message.</p><p>provider down</p>', 'note', NULL, 1000, 'first_mate'),
                ('01960000-0000-7000-8000-000000000009', '01960000-0000-7000-8000-000000000002', 'The first mate hit an error during this work', '<p>The first mate hit an error after starting this work, so it did not try this message again.</p><p>crashed</p>', 'note', NULL, 1000, 'first_mate'),
                ('01960000-0000-7000-8000-000000000010', '01960000-0000-7000-8000-000000000002', 'first mate musings', '<p>The first mate could not handle this message.</p>', 'note', NULL, 1000, 'crewmate');
             INSERT INTO first_mate_session (id, agent, acp_session_id, updated_at_ms, first_prompt_done) VALUES
                (1, 'devin', 'assistant-acp', 1000, 1);
             INSERT INTO first_mate_actions (message_id, task_id, action, confirmed, created_at_ms) VALUES
                ('01960000-0000-7000-8000-000000000004', '01960000-0000-7000-8000-000000000002', '{}', 1, 1000);
             INSERT INTO task_events (task_id, at_ms, body) VALUES
                (NULL, 1000, '{"type":"firstMateSessionStartedFresh"}');"#,
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    let conn = Connection::open(&path).unwrap();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let renamed_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('assistant_session', 'assistant_actions')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(renamed_tables, 2);
    let old_tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('first_mate_session', 'first_mate_actions')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_tables, 0);
    let inbox_recipients: Vec<String> = conn
        .prepare("SELECT recipient_kind FROM inbox_messages ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        inbox_recipients,
        ["assistant", "crew_session", "crew_session"]
    );
    let rebrief: (String, String) = conn
        .query_row(
            "SELECT recipient_session_id, body FROM inbox_messages ORDER BY seq DESC LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(rebrief.0, "01960000-0000-7000-8000-000000000003");
    let rebrief_body: serde_json::Value = serde_json::from_str(&rebrief.1).unwrap();
    assert_eq!(rebrief_body["type"], "userText");
    let rebrief_text = rebrief_body["text"].as_str().unwrap();
    assert!(rebrief_text.contains("assistant"));
    assert!(rebrief_text.contains("hands you work"));
    assert!(!rebrief_text.contains("first mate"));
    let timer_recipient: String = conn
        .query_row("SELECT recipient_kind FROM timers", [], |row| row.get(0))
        .unwrap();
    assert_eq!(timer_recipient, "assistant");
    let posted_by: String = conn
        .query_row(
            "SELECT posted_by FROM cards WHERE id = '01960000-0000-7000-8000-000000000007'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(posted_by, "assistant");
    let card_texts: Vec<(String, String)> = conn
        .prepare("SELECT title, body_html FROM cards ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        card_texts,
        [
            (
                "Pick".to_owned(),
                "<p>?</p>".to_owned(),
            ),
            (
                "The assistant could not handle this".to_owned(),
                "<p>The assistant could not handle this message.</p><p>provider down</p>".to_owned(),
            ),
            (
                "The assistant hit an error during this work".to_owned(),
                "<p>The assistant hit an error after starting this work, so it did not try this message again.</p><p>crashed</p>".to_owned(),
            ),
            (
                "first mate musings".to_owned(),
                "<p>The assistant could not handle this message.</p>".to_owned(),
            ),
        ]
    );
    let first_prompt_done: bool = conn
        .query_row(
            "SELECT first_prompt_done FROM assistant_session",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!first_prompt_done);
    let action_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM assistant_actions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(action_count, 1);
    let event_type: String = conn
        .query_row(
            "SELECT json_extract(body, '$.type') FROM task_events",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(event_type, "assistantSessionStartedFresh");
    let mut foreign_key_check = conn.prepare("PRAGMA foreign_key_check").unwrap();
    assert!(!foreign_key_check.exists([]).unwrap());
    drop(foreign_key_check);
    drop(conn);

    let project_id: ProjectId = "01960000-0000-7000-8000-000000000001".parse().unwrap();
    let reader = store.reader().unwrap();
    assert_eq!(
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
            .len(),
        1
    );
    drop(reader);
    let writer = store.writer();
    writer
        .post_user_message(project_id, "keep going")
        .await
        .unwrap();
    writer
        .record_assistant_session(AgentKind::Devin, "new-assistant-acp".to_owned())
        .await
        .unwrap();
    store.close().await;
}

#[tokio::test]
async fn task_record_gathers_the_task_and_its_worker_messages() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let other = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let other_session = recorded_session(&fixture, &other).await;
    writer
        .post_user_message(task.project_id, "hello assistant")
        .await
        .unwrap();
    writer
        .post_crew_report(InboxRecipient::Assistant, session.id, "first pass done")
        .await
        .unwrap();
    writer
        .post_crew_report(InboxRecipient::Assistant, other_session.id, "elsewhere")
        .await
        .unwrap();
    let (card, _) = writer
        .post_session_card(session.id, "findings", "<p>body</p>", CardShape::Note)
        .await
        .unwrap();
    writer
        .report_session_status(session.id, TaskState::Waiting, "need a choice".to_owned())
        .await
        .unwrap();
    writer
        .steer_session(session.id, "use sqlite")
        .await
        .unwrap();

    let reader = fixture.store.reader().unwrap();
    let record = reader.task_record(task.id).unwrap().unwrap();

    assert_eq!(record.task.id, task.id);
    assert_eq!(record.task.state, TaskState::Running);
    assert_eq!(record.cards, vec![card.clone()]);
    assert_eq!(record.sessions, vec![session.clone()]);
    assert_eq!(record.events, reader.events(task.id).unwrap());
    let bodies: Vec<InboxMessageBody> = record
        .messages
        .iter()
        .map(|message| message.body.clone())
        .collect();
    assert_eq!(
        bodies,
        vec![
            InboxMessageBody::UserText {
                text: "opening prompt".to_owned(),
                attachments: Vec::new(),
            },
            InboxMessageBody::CrewReport {
                session_id: session.id,
                report: "first pass done".to_owned()
            },
            InboxMessageBody::CardPosted {
                session_id: session.id,
                card_id: card.id
            },
            InboxMessageBody::StatusReported {
                session_id: session.id,
                state: TaskState::Waiting,
                reason: "need a choice".to_owned()
            },
            InboxMessageBody::UserText {
                text: "use sqlite".to_owned(),
                attachments: Vec::new(),
            },
        ]
    );
    assert!(
        record
            .messages
            .windows(2)
            .all(|pair| pair[0].seq < pair[1].seq)
    );
}

#[tokio::test]
async fn task_record_of_an_unknown_task_is_none() {
    let fixture = Fixture::new();
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.task_record(TaskId::new()).unwrap(), None);
}

#[tokio::test]
async fn migration_from_version_19_defaults_project_crew_agents_to_devin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in [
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
        ] {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", 19).unwrap();
        conn.execute(
            "INSERT INTO projects (id, name, repo_path, care, reviewer_model, created_at_ms) VALUES (?1, 'demo', '/repos/demo', 'default', NULL, 1)",
            [ProjectId::new().to_string()],
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();
    let project = store.reader().unwrap().projects().unwrap().remove(0);
    assert_eq!(project.crew_agent, AgentKind::Devin);
    store.close().await;
}

#[tokio::test]
async fn databases_from_before_finish_modes_open_with_their_rows_and_keep_landing_here() {
    const BEFORE: [&str; 27] = [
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
    ];
    const V0_2_0: usize = 21;
    const ROWS: &str = r#"INSERT INTO projects (id, name, repo_path, care, reviewer_model, created_at_ms) VALUES
            ('00000000-0000-7000-8000-000000000001', 'demo', '/repos/demo', 'quick', NULL, 1);
         INSERT INTO tasks (id, project_id, title, brief, state, number, created_at_ms, updated_at_ms) VALUES
            ('00000000-0000-7000-8000-000000000002', '00000000-0000-7000-8000-000000000001', 'work', 'brief', 'running', 1, 1, 1);
         INSERT INTO task_events (task_id, at_ms, body) VALUES
            ('00000000-0000-7000-8000-000000000002', 1, '{"type":"pullRequestMergeCardPosted","cardId":"00000000-0000-7000-8000-000000000003","url":"https://github.com/acme/demo/pull/1","head":"abc"}');"#;
    const NEWEST_ROWS: &str = "INSERT INTO directions (id, project_id, text, created_at_ms, updated_at_ms) VALUES
            ('00000000-0000-7000-8000-000000000004', '00000000-0000-7000-8000-000000000001', 'Keep it short.', 1, 1);
         INSERT INTO remembered_commands (project_id, command, created_at_ms) VALUES
            ('00000000-0000-7000-8000-000000000001', 'cargo test --locked', 1);
         UPDATE projects SET crew_agent = 'codex';
         UPDATE app_settings SET assistant_agent = 'claude', reviewer_agent = 'devin';";

    for (version, rows, crew_agent, assistant, remembered) in [
        (V0_2_0, "", AgentKind::Devin, AgentKind::Devin, 0),
        (
            BEFORE.len(),
            NEWEST_ROWS,
            AgentKind::Codex,
            AgentKind::Claude,
            1,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crewdeck.db");
        {
            let connection = Connection::open(&path).unwrap();
            for migration in &BEFORE[..version] {
                connection.execute_batch(migration).unwrap();
            }
            connection
                .pragma_update(None, "user_version", i64::try_from(version).unwrap())
                .unwrap();
            connection.execute_batch(ROWS).unwrap();
            connection.execute_batch(rows).unwrap();
        }

        let store = Store::open(&path).unwrap();

        let reader = store.reader().unwrap();
        let project = reader.projects().unwrap().remove(0);
        assert_eq!(project.finish_mode, crewdeck_types::FinishMode::Land);
        assert_eq!(project.care, CareLevel::Quick);
        assert_eq!(project.crew_agent, crew_agent);
        let settings = reader.settings().unwrap();
        assert_eq!(settings.assistant_agent, Some(assistant));
        assert_eq!(reader.remembered_commands().unwrap().len(), remembered);
        assert_eq!(reader.directions().unwrap().len(), remembered);
        let task = reader.tasks(project.id).unwrap().remove(0);
        assert_eq!((task.title.as_str(), task.number), ("work", 1));
        let events = reader.events(task.id).unwrap();
        assert!(
            matches!(
                &events[0].kind,
                TaskEventKind::PullRequestMergeCardPosted { base: None, checks: None, head, .. }
                    if head == "abc"
            ),
            "{events:?}"
        );
        drop(reader);
        store.close().await;
    }
}

#[tokio::test]
async fn project_finish_mode_starts_at_land_and_survives_adding_the_project_again() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    assert_eq!(project.finish_mode, crewdeck_types::FinishMode::Land);

    let changed = writer
        .set_project_finish_mode(project.id, crewdeck_types::FinishMode::PullRequest)
        .await
        .unwrap();
    assert_eq!(changed.finish_mode, crewdeck_types::FinishMode::PullRequest);
    let stored = fixture.store.reader().unwrap().project(project.id).unwrap();
    assert_eq!(stored, Some(changed));

    let error = writer
        .set_project_finish_mode(ProjectId::new(), crewdeck_types::FinishMode::PullRequest)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not found"), "{error}");
    fixture.store.close().await;
}

#[tokio::test]
async fn a_second_merge_is_refused_by_the_store_until_the_first_is_settled() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let task = fixture.task_in(TaskState::Running).await;
    let (first, second) = (CardId::new(), CardId::new());
    let url = "https://github.com/acme/demo/pull/1";
    writer
        .record_pull_request_merge_sent(task.id, first, url, "head")
        .await
        .unwrap();

    for card in [first, second] {
        let error = writer
            .record_pull_request_merge_sent(task.id, card, url, "head")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("already sent"), "{error}");
    }
    writer
        .record_pull_request_merge_refused(task.id, second, url, "head", None, "unrelated")
        .await
        .unwrap();
    writer
        .record_pull_request_merge_sent(task.id, second, url, "head")
        .await
        .unwrap_err();

    writer
        .record_pull_request_merge_refused(task.id, first, url, "head", None, "refused")
        .await
        .unwrap();
    let error = writer
        .record_pull_request_merge_sent(task.id, first, url, "head")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already sent"), "{error}");
    writer
        .record_pull_request_merge_sent(task.id, second, url, "head")
        .await
        .unwrap();
    fixture.store.close().await;
}

fn saved_from(task: TaskId) -> SavedStart {
    SavedStart {
        from_task_id: task,
        base: "main".to_owned(),
        head: "aaa".to_owned(),
        start: "bbb".to_owned(),
    }
}

#[tokio::test]
async fn starting_again_opens_one_linked_task_until_it_finishes() {
    let fixture = Fixture::new();
    let old = fixture.task_in(TaskState::Done).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let old_events = reader.events(old.id).unwrap();

    let (first, created) = writer.start_task_again(saved_from(old.id)).await.unwrap();
    assert!(created);
    assert_eq!(first.state, TaskState::Queued);
    assert_eq!((&first.title, &first.brief), (&old.title, &old.brief));
    assert!(first.number > old.number);
    assert!(
        reader
            .events(first.id)
            .unwrap()
            .iter()
            .any(|event| event.kind
                == TaskEventKind::StartedAgain {
                    saved: saved_from(old.id)
                })
    );
    let message = reader
        .oldest_unacknowledged_inbox_message(&InboxRecipient::Assistant)
        .unwrap()
        .unwrap();
    assert_eq!(
        message.body,
        InboxMessageBody::TaskStartedAgain { task_id: first.id }
    );

    let (again, created) = writer.start_task_again(saved_from(old.id)).await.unwrap();
    assert_eq!((again.id, created), (first.id, false));

    let cards = writer
        .report_unhandled_assistant_message(message.id, "Not handled", "<p>failed</p>", "failed")
        .await
        .unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(
        reader.task(first.id).unwrap().unwrap().state,
        TaskState::Cancelled
    );
    let (second, created) = writer.start_task_again(saved_from(old.id)).await.unwrap();
    assert!(created);
    assert_ne!(second.id, first.id);

    assert_eq!(
        reader
            .task_record(old.id)
            .unwrap()
            .unwrap()
            .started_again_as,
        [first.id, second.id]
    );
    assert_eq!(reader.events(old.id).unwrap(), old_events);
    assert_eq!(reader.task(old.id).unwrap().unwrap(), old);
}

#[tokio::test]
async fn a_record_lists_only_the_tasks_started_from_that_task() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let mut started = Vec::new();
    for project in ["one", "two"] {
        let project = writer
            .create_project(project, format!("/repos/{project}"))
            .await
            .unwrap();
        let mut old = Vec::new();
        for title in ["First", "Second"] {
            old.push(writer.create_task(project.id, title, "").await.unwrap().id);
        }
        for id in old.into_iter().rev() {
            let (task, _) = writer.start_task_again(saved_from(id)).await.unwrap();
            started.push((id, vec![task.id]));
            started.push((task.id, Vec::new()));
        }
    }

    let reader = fixture.store.reader().unwrap();
    for (id, expected) in started {
        assert_eq!(
            reader.task_record(id).unwrap().unwrap().started_again_as,
            expected
        );
    }
}

#[tokio::test]
async fn a_task_of_a_removed_project_does_not_start_again() {
    let fixture = Fixture::new();
    let old = fixture.task_in(TaskState::Done).await;
    let writer = fixture.store.writer();
    writer.remove_project(old.project_id).await.unwrap();

    let err = writer
        .start_task_again(saved_from(old.id))
        .await
        .unwrap_err();

    assert!(
        matches!(
            err,
            Error::NotFound {
                kind: "project",
                ..
            }
        ),
        "{err}"
    );
}

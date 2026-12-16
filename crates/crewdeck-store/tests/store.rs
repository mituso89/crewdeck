#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;

use crewdeck_store::{Error, NewAgentSession, SCHEMA_VERSION, Store, Writer};
use crewdeck_types::{
    AgentKind, CardShape, DecisionOption, ProjectId, Task, TaskEventKind, TaskState,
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
            })
            .collect(),
        answer: None,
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
            "agent_sessions",
            "cards",
            "inbox_messages",
            "projects",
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
    assert_eq!(checked, 8);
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
    assert_eq!(checked, 36 - 8);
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

    let err = writer.answer_decision(card.id, "maybe").await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
    let answered = writer.answer_decision(card.id, "yes").await.unwrap();
    assert_eq!(
        answered.shape,
        CardShape::Decision {
            options: match decision(&["yes", "no"]) {
                CardShape::Decision { options, .. } => options,
                CardShape::Note => unreachable!(),
            },
            answer: Some("yes".to_owned()),
        }
    );
    assert_eq!(reader.card(card.id).unwrap().unwrap(), answered);
    let err = writer.answer_decision(card.id, "no").await.unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");

    let kinds: Vec<TaskEventKind> = reader
        .events(task.id)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds[kinds.len() - 2..],
        [
            TaskEventKind::CardEmitted { card_id: card.id },
            TaskEventKind::DecisionAnswered {
                card_id: card.id,
                option_id: "yes".to_owned()
            },
        ]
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
    let err = writer.answer_decision(note.id, "yes").await.unwrap_err();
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
                }],
                answer: Some("a".to_owned()),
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
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let mut recorded = Vec::new();
    for (agent, mode) in [
        (AgentKind::Devin, None),
        (AgentKind::Claude, Some("default")),
        (AgentKind::Codex, Some("agent")),
    ] {
        recorded.push(
            writer
                .record_session(NewAgentSession {
                    task_id: task.id,
                    agent,
                    model: format!("{agent}-model"),
                    mode: mode.map(str::to_owned),
                    acp_session_id: format!("{agent}-acp-1"),
                })
                .await
                .unwrap(),
        );
    }
    let reader = fixture.store.reader().unwrap();
    let mut stored = reader.sessions(task.id).unwrap();
    stored.sort_by_key(|s| s.id);
    assert_eq!(stored, recorded);
    let session_events: HashSet<_> = reader
        .events(task.id)
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.kind {
            TaskEventKind::SessionRecorded { session_id } => Some(session_id),
            _ => None,
        })
        .collect();
    assert_eq!(session_events, recorded.iter().map(|s| s.id).collect());

    let duplicate = writer
        .record_session(NewAgentSession {
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "m".to_owned(),
            mode: None,
            acp_session_id: "devin-acp-1".to_owned(),
        })
        .await
        .unwrap_err();
    assert!(matches!(duplicate, Error::AlreadyExists(_)), "{duplicate}");
    assert_eq!(reader.sessions(task.id).unwrap().len(), recorded.len());
    assert_eq!(reader.events(task.id).unwrap().len(), 2 + recorded.len());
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
        .transition_task(crewdeck_types::TaskId::new(), TaskState::Running, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::NotFound { kind: "task", .. }), "{err}");
    let project = fixture.project().await;
    let err = writer
        .create_project("again", "/repos/demo")
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AlreadyExists(_)), "{err}");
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
        .record_session(NewAgentSession {
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "old-model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
        })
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
async fn unchanged_session_settings_write_nothing_and_blank_mode_becomes_none() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = writer
        .record_session(NewAgentSession {
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
        })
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
        .record_session(NewAgentSession {
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
        })
        .await
        .unwrap();
    let error = writer
        .update_session_settings(session.id, " ", None)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Invalid(_)), "{error}");
    let error = writer
        .update_session_settings(crewdeck_types::AgentSessionId::new(), "model", None)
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

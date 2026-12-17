#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;

use crewdeck_store::{Error, NewAgentSession, SCHEMA_VERSION, Store, Writer};
use crewdeck_types::{
    AgentKind, AgentSessionId, CardId, CardShape, ClaudeSignIn, DecisionOption, ProjectId, Task,
    TaskEventKind, TaskState,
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
            "agent_sessions",
            "agent_settings",
            "app_settings",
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
async fn recording_a_second_open_session_is_refused_transactionally() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let first = writer
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
            worktree_path: None,
        })
        .await
        .unwrap();

    let second = writer
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-2".to_owned(),
            worktree_path: None,
        })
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
        .set_session_state(first.id, crewdeck_types::SessionState::Dead, None)
        .await
        .unwrap();
    let after_death = writer
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-3".to_owned(),
            worktree_path: None,
        })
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
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
            worktree_path: None,
        })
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
                .record_session(NewAgentSession {
                    id: AgentSessionId::new(),
                    task_id: task.id,
                    agent,
                    model: format!("{agent}-model"),
                    mode: mode.map(str::to_owned),
                    acp_session_id: format!("{agent}-acp-1"),
                    worktree_path: None,
                })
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
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: duplicate_task.id,
            agent: AgentKind::Devin,
            model: "m".to_owned(),
            mode: None,
            acp_session_id: "devin-acp-1".to_owned(),
            worktree_path: None,
        })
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
        .transition_task(crewdeck_types::TaskId::new(), TaskState::Running, None)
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
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "old-model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
            worktree_path: None,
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
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
            worktree_path: None,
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
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: None,
            acp_session_id: "acp-1".to_owned(),
            worktree_path: None,
        })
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
async fn resolving_the_last_open_card_moves_a_waiting_task_back_to_running() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Waiting).await;
    let writer = fixture.store.writer();
    let reader = fixture.store.reader().unwrap();
    let merge = writer
        .emit_card(task.id, "Merge?", "", decision(&["yes", "no"]))
        .await
        .unwrap();
    let note = writer
        .emit_card(task.id, "Note", "", CardShape::Note)
        .await
        .unwrap();

    writer.answer_decision(merge.id, "no", None).await.unwrap();
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Waiting
    );
    let events_before = reader.events(task.id).unwrap().len();

    writer.acknowledge_note(note.id).await.unwrap();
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
            TaskEventKind::NoteAcknowledged { card_id: note.id },
            TaskEventKind::StateChanged {
                from: TaskState::Waiting,
                to: TaskState::Running,
                reason: None,
            },
        ]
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
    fixture
        .store
        .writer()
        .record_session(NewAgentSession {
            id: AgentSessionId::new(),
            task_id: task.id,
            agent: AgentKind::Devin,
            model: "model".to_owned(),
            mode: Some("ask".to_owned()),
            acp_session_id: format!("acp-{}", AgentSessionId::new()),
            worktree_path: Some("/worktrees/task".to_owned()),
        })
        .await
        .unwrap()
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
    assert_eq!(session.state, crewdeck_types::SessionState::Active);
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
        .set_session_state(session.id, crewdeck_types::SessionState::Active, None)
        .await
        .unwrap();
    assert_eq!(same, session);
    let before_events = fixture.store.reader().unwrap().events(task.id).unwrap();

    let dead = writer
        .set_session_state(
            session.id,
            crewdeck_types::SessionState::Dead,
            Some("process exited".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(dead.state, crewdeck_types::SessionState::Dead);
    let reader = fixture.store.reader().unwrap();
    let events = reader.events(task.id).unwrap();
    assert_eq!(events.len(), before_events.len() + 1);
    assert_eq!(
        events.last().unwrap().kind,
        TaskEventKind::SessionStateChanged {
            session_id: session.id,
            from: crewdeck_types::SessionState::Active,
            to: crewdeck_types::SessionState::Dead,
            reason: Some("process exited".to_owned()),
        }
    );
    let message = reader
        .oldest_unacknowledged_inbox_message(&crewdeck_types::InboxRecipient::FirstMate)
        .unwrap()
        .unwrap();
    assert_eq!(
        message.body,
        crewdeck_types::InboxMessageBody::SessionDied {
            session_id: session.id,
            reason: "process exited".to_owned(),
        }
    );

    let revived = writer
        .set_session_state(
            session.id,
            crewdeck_types::SessionState::Active,
            Some("resumed".to_owned()),
        )
        .await
        .unwrap();
    assert_eq!(revived.state, crewdeck_types::SessionState::Active);
    let closed = writer
        .set_session_state(session.id, crewdeck_types::SessionState::Closed, None)
        .await
        .unwrap();
    assert_eq!(closed.state, crewdeck_types::SessionState::Closed);
    assert_eq!(reader.open_sessions().unwrap().len(), 0);
    let err = writer
        .set_session_state(session.id, crewdeck_types::SessionState::Active, None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Invalid(_)), "{err}");
}

#[tokio::test]
async fn post_session_card_writes_the_card_event_and_first_mate_message() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    let (card, message) = writer
        .post_session_card(session.id, "findings", "<p>body</p>", CardShape::Note)
        .await
        .unwrap();
    assert_eq!(card.task_id, task.id);
    assert_eq!(message.recipient, crewdeck_types::InboxRecipient::FirstMate);
    assert_eq!(
        message.body,
        crewdeck_types::InboxMessageBody::CardPosted {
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
async fn permission_cards_and_status_reports_write_their_first_mate_messages() {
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
        crewdeck_types::InboxMessageBody::PermissionRequested {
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
        crewdeck_types::InboxMessageBody::StatusReported {
            session_id: session.id,
            state: TaskState::Waiting,
            reason: "needs an answer".to_owned(),
        }
    );
    let reader = fixture.store.reader().unwrap();
    let messages = reader
        .unacknowledged_inbox_messages(&crewdeck_types::InboxRecipient::FirstMate)
        .unwrap();
    assert_eq!(messages.len(), 2);
}

#[tokio::test]
async fn a_status_report_in_the_current_state_reaches_the_first_mate_without_a_state_change() {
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
        crewdeck_types::InboxMessageBody::StatusReported {
            session_id: session.id,
            state: TaskState::Running,
            reason: "reading the code".to_owned(),
        }
    );
    assert_eq!(
        reader.task(task.id).unwrap().unwrap().state,
        TaskState::Running
    );
    assert_eq!(reader.events(task.id).unwrap(), events_before);
    let messages = reader
        .unacknowledged_inbox_messages(&crewdeck_types::InboxRecipient::FirstMate)
        .unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|message| matches!(
                message.body,
                crewdeck_types::InboxMessageBody::StatusReported { .. }
            ))
            .count(),
        1
    );
}

#[tokio::test]
async fn session_scoped_writes_refuse_a_closed_session() {
    let fixture = Fixture::new();
    let task = fixture.task_in(TaskState::Running).await;
    let writer = fixture.store.writer();
    let session = recorded_session(&fixture, &task).await;
    writer
        .set_session_state(session.id, crewdeck_types::SessionState::Closed, None)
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
async fn settings_defaults_are_subscription_and_no_models() {
    let fixture = Fixture::new();

    let settings = fixture.store.reader().unwrap().settings().unwrap();

    assert_eq!(settings.claude_sign_in, ClaudeSignIn::Subscription);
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
        .set_claude_sign_in(ClaudeSignIn::ApiKey)
        .await
        .unwrap();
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

    assert_eq!(settings.claude_sign_in, ClaudeSignIn::ApiKey);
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
    writer.remove_project(project.id).await.unwrap();

    let revived = writer
        .create_project("new name", "/repos/revive")
        .await
        .unwrap();

    assert_eq!(revived.id, project.id);
    assert_eq!(revived.name, "new name");
    assert_eq!(revived.created_at_ms, project.created_at_ms);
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

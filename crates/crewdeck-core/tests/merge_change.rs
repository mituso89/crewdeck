#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_store::{LocalMergeCardDetails, NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardId, CardShape, DecisionOption, ReviewFinding,
    ReviewRequest, ReviewVerdict, SessionRole, SessionState, TaskId, TaskState, WorkerLocation,
};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    task: TaskId,
}

fn session(task_id: TaskId, role: SessionRole) -> NewAgentSession {
    let id = AgentSessionId::new();
    NewAgentSession {
        id,
        task_id,
        agent: AgentKind::Devin,
        model: Some(match role {
            SessionRole::Builder => "swe-2".to_owned(),
            SessionRole::Reviewer => "opus".to_owned(),
        }),
        mode: None,
        acp_session_id: id.to_string(),
        worktree_path: None,
        role,
        worker_location: WorkerLocation::Local,
    }
}

fn finding(line: Option<u32>, note: &str) -> ReviewFinding {
    ReviewFinding {
        file: "src/lib.rs".to_owned(),
        line,
        note: note.to_owned(),
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let project = writer.create_project("demo", "/repo").await.unwrap();
        let task = writer
            .create_task(project.id, "Fix it", "brief")
            .await
            .unwrap();
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await
            .unwrap();
        writer
            .record_session(session(task.id, SessionRole::Builder), "prompt".to_owned())
            .await
            .unwrap();
        Self {
            _dir: dir,
            store,
            task: task.id,
        }
    }

    async fn review(&self, head: &str, verdict: ReviewVerdict, findings: Vec<ReviewFinding>) {
        let writer = self.store.writer();
        let reviewer = writer
            .record_review_session(
                session(self.task, SessionRole::Reviewer),
                ReviewRequest {
                    head: head.to_owned(),
                    base: "base".to_owned(),
                    builder_model: Some("swe-2".to_owned()),
                    reviewer_model: "opus".to_owned(),
                },
            )
            .await
            .unwrap();
        writer
            .record_review(reviewer.id, verdict, "summary".to_owned(), findings)
            .await
            .unwrap();
        writer
            .set_session_state(reviewer.id, SessionState::Closed, None)
            .await
            .unwrap();
    }

    async fn merge_card(&self, base_head: &str, head: &str) -> Card {
        self.store
            .writer()
            .emit_local_merge_card(
                self.task,
                "Merge it?",
                "body",
                CardShape::Decision {
                    options: ["land", "discard"]
                        .map(|id| DecisionOption {
                            id: id.to_owned(),
                            label: id.to_owned(),
                            recommended: false,
                        })
                        .to_vec(),
                    answer: None,
                    expired_at_ms: None,
                },
                LocalMergeCardDetails {
                    branch: "task".to_owned(),
                    base: "main".to_owned(),
                    base_head: base_head.to_owned(),
                    head: head.to_owned(),
                },
            )
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_merge_card_gives_every_finding_of_its_own_commit() {
    let fixture = Fixture::new().await;
    let stale = finding(Some(1), "fixed since");
    let current = vec![
        finding(Some(7), "a <b>name</b> to improve"),
        finding(None, "no line known"),
    ];
    fixture
        .review("old", ReviewVerdict::NeedsChanges, vec![stale])
        .await;
    fixture
        .review("new", ReviewVerdict::LooksGood, current.clone())
        .await;
    let card = fixture.merge_card("base", "new").await;

    let review = crewdeck_core::merge_review(&fixture.store, card.id)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(review.head, "new");
    assert!(review.reviewed);
    assert_eq!(review.findings, current);
}

#[tokio::test]
async fn findings_of_an_older_commit_are_never_given_as_current() {
    let fixture = Fixture::new().await;
    fixture
        .review(
            "old",
            ReviewVerdict::NeedsChanges,
            vec![finding(Some(1), "about the old commit")],
        )
        .await;
    let card = fixture.merge_card("base", "new").await;

    let review = crewdeck_core::merge_review(&fixture.store, card.id)
        .await
        .unwrap()
        .unwrap();

    assert!(!review.reviewed);
    assert!(review.findings.is_empty());
}

#[tokio::test]
async fn cards_without_a_local_merge_have_no_review() {
    let fixture = Fixture::new().await;
    let note = fixture
        .store
        .writer()
        .emit_card(fixture.task, "Note", "body", CardShape::Note)
        .await
        .unwrap();
    for card in [note.id, CardId::new()] {
        let review = crewdeck_core::merge_review(&fixture.store, card)
            .await
            .unwrap();
        assert_eq!(review, None);
    }
}

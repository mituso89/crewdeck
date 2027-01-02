#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{
    BatchState, BatchTask, ClosingNote, Error, MergeBatch, NewAgentSession, NewMergeBatch, Store,
};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardPurpose, CardShape, CommitIntoTarget, DecisionOption,
    FinishMode, InboxRecipient, MoveStart, Project, ReviewRequest, ReviewVerdict, SessionRole,
    SessionState, TaskEvent, TaskEventKind, TaskId, TaskState, WorkerLocation,
};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    store: Store,
    project: Project,
    tasks: Vec<TaskId>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
        let project = store
            .writer()
            .create_project("demo", "/repos/demo")
            .await
            .unwrap();
        let mut tasks = Vec::new();
        for title in ["one", "two", "three"] {
            let writer = store.writer();
            let task = writer
                .create_task(project.id, title, "brief")
                .await
                .unwrap();
            tasks.push(task.id);
        }
        Self {
            _dir: dir,
            store,
            project,
            tasks,
        }
    }

    fn joined(&self, count: usize, head: &str) -> NewMergeBatch {
        NewMergeBatch {
            finish_mode: FinishMode::Land,
            change: CommitIntoTarget {
                project_id: self.project.id,
                base: "main".to_owned(),
                base_head: "base-head".to_owned(),
                head: head.to_owned(),
            },
            tasks: self.tasks[..count]
                .iter()
                .map(|task_id| BatchTask {
                    task_id: *task_id,
                    branch: format!("branch-{task_id}"),
                    head: format!("head-{task_id}"),
                    left_out: None,
                })
                .collect(),
        }
    }

    async fn open(&self, new: NewMergeBatch) -> MergeBatch {
        self.store
            .writer()
            .open_merge_batch(new, "the tasks changed")
            .await
            .unwrap()
            .unwrap()
    }

    async fn post(&self, batch: &MergeBatch) -> Option<Card> {
        let shape = CardShape::Decision {
            options: vec![DecisionOption {
                id: "land".to_owned(),
                label: "Land".to_owned(),
                recommended: true,
            }],
            answer: None,
            expired_at_ms: None,
        };
        self.store
            .writer()
            .post_merge_batch_card(batch.id, "Land together?", "<p>body</p>", shape)
            .await
            .unwrap()
    }

    fn on_card(&self, card: &Card) -> MergeBatch {
        let reader = self.store.reader().unwrap();
        reader.merge_batch_on_card(card.id).unwrap().unwrap()
    }

    fn waiting_for_the_assistant(&self) -> usize {
        let reader = self.store.reader().unwrap();
        let waiting = reader.unacknowledged_inbox_messages(&InboxRecipient::Assistant);
        waiting.unwrap().len()
    }

    fn events(&self, task_id: TaskId) -> Vec<TaskEventKind> {
        let events = self.store.reader().unwrap().events(task_id).unwrap();
        events.into_iter().map(|event| event.kind).collect()
    }

    async fn review(&self, task_id: TaskId, head: &str) {
        let reviewer = session(task_id, SessionRole::Reviewer, "opus");
        let id = reviewer.id;
        let writer = self.store.writer();
        writer
            .record_review_session(reviewer, request(head, "opus"))
            .await
            .unwrap();
        writer
            .record_review(id, ReviewVerdict::LooksGood, "fine".to_owned(), Vec::new())
            .await
            .unwrap();
        writer
            .set_session_state(id, SessionState::Closed, None)
            .await
            .unwrap();
    }

    fn combined_marks(&self, task_id: TaskId) -> Vec<bool> {
        let reader = self.store.reader().unwrap();
        let marks = |events: Vec<TaskEvent>| {
            events
                .into_iter()
                .filter(|event| event.task_id == Some(task_id))
                .filter(|event| {
                    matches!(
                        event.kind,
                        TaskEventKind::ReviewRequested { .. } | TaskEventKind::Reviewed { .. }
                    )
                })
                .map(|event| event.combined_review)
                .collect::<Vec<_>>()
        };
        let of_task = marks(reader.events(task_id).unwrap());
        assert_eq!(
            marks(reader.task_record(task_id).unwrap().unwrap().events),
            of_task
        );
        assert_eq!(marks(reader.snapshot().unwrap().activity), of_task);
        of_task
    }

    async fn session(&self, task_id: TaskId, model: &str) {
        let new = session(task_id, SessionRole::Builder, model);
        self.store
            .writer()
            .record_session(new, "build")
            .await
            .unwrap();
    }
}

fn session(task_id: TaskId, role: SessionRole, model: &str) -> NewAgentSession {
    let id = AgentSessionId::new();
    NewAgentSession {
        id,
        task_id,
        agent: AgentKind::Devin,
        model: Some(model.to_owned()),
        mode: None,
        acp_session_id: id.to_string(),
        worktree_path: None,
        role,
        worker_location: WorkerLocation::Local,
    }
}

fn request(head: &str, reviewer: &str) -> ReviewRequest {
    ReviewRequest {
        head: head.to_owned(),
        base: "base-head".to_owned(),
        builder_model: Some("swe-2".to_owned()),
        reviewer_model: reviewer.to_owned(),
        asked_model: None,
    }
}

#[tokio::test]
async fn a_batch_needs_two_tasks_listed_before_the_ones_left_out() {
    let fixture = Fixture::new().await;
    let one = fixture.joined(1, "combined");
    let mut mixed = fixture.joined(3, "combined");
    mixed.tasks[1].left_out = Some("conflict".to_owned());
    for new in [one, mixed] {
        let refused = fixture
            .store
            .writer()
            .open_merge_batch(new, "changed")
            .await;
        assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    }
}

#[tokio::test]
async fn the_card_belongs_to_the_first_task_and_names_only_the_tasks_that_land() {
    let fixture = Fixture::new().await;
    let mut new = fixture.joined(3, "combined");
    new.tasks[2].left_out = Some("its changes conflict".to_owned());
    let batch = fixture.open(new.clone()).await;
    assert!(batch.offers_the_same_as(&new));
    let card = fixture.post(&batch).await.unwrap();

    assert_eq!(card.task_id, fixture.tasks[0]);
    assert_eq!(card.purpose, CardPurpose::Merge);
    assert_eq!(card.together, fixture.tasks[..2]);
    assert_eq!(fixture.on_card(&card).tasks, new.tasks);
    assert!(fixture.post(&batch).await.is_none());
}

#[tokio::test]
async fn a_new_batch_replaces_the_open_one_for_the_same_target_only() {
    let fixture = Fixture::new().await;
    let old = fixture.open(fixture.joined(2, "first")).await;
    let old_card = fixture.post(&old).await.unwrap();
    let mut other = fixture.joined(2, "other");
    other.change.base = "release".to_owned();
    fixture.open(other).await;
    let new = fixture.open(fixture.joined(3, "second")).await;

    assert_eq!(fixture.on_card(&old_card).state, BatchState::Replaced);
    let reader = fixture.store.reader().unwrap();
    let card = reader.card(old_card.id).unwrap().unwrap();
    assert!(card.body_html.ends_with("<p>the tasks changed</p>"));
    assert!(card.resolved_at_ms.is_some());
    let open = reader.open_merge_batches(fixture.project.id).unwrap();
    let heads = open.iter().map(|batch| batch.change.head.as_str());
    assert_eq!(
        heads.collect::<Vec<_>>(),
        [new.change.head.as_str(), "other"]
    );
}

#[tokio::test]
async fn landing_records_every_task_once_with_its_own_commit() {
    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    for _ in 0..2 {
        fixture
            .store
            .writer()
            .record_merge_batch_landed(batch.id)
            .await
            .unwrap();
    }
    for task_id in &fixture.tasks[..2] {
        let merged = fixture
            .events(*task_id)
            .into_iter()
            .filter(|kind| matches!(kind, TaskEventKind::LocalMerged { .. }))
            .collect::<Vec<_>>();
        assert_eq!(
            merged,
            [TaskEventKind::LocalMerged {
                card_id: card.id,
                branch: format!("branch-{task_id}"),
                base: "main".to_owned(),
                head: format!("head-{task_id}"),
            }]
        );
    }
    assert_eq!(fixture.on_card(&card).state, BatchState::Landed);
}

#[tokio::test]
async fn a_landed_batch_cannot_be_refused_afterwards() {
    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    fixture.post(&batch).await.unwrap();
    let writer = fixture.store.writer();
    writer.record_merge_batch_landed(batch.id).await.unwrap();
    let refused = writer
        .record_merge_batch_refused(batch.id, None, "too late")
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
}

#[tokio::test]
async fn a_combined_review_refuses_the_builder_model_of_every_joined_task() {
    let fixture = Fixture::new().await;
    let [first, second, _] = fixture.tasks[..] else {
        unreachable!("three tasks");
    };
    fixture.session(first, "swe-2").await;
    fixture.session(second, "opus").await;
    fixture.open(fixture.joined(2, "combined")).await;
    let writer = fixture.store.writer();

    let refused = writer
        .record_review_session(
            session(first, SessionRole::Reviewer, "opus"),
            request("combined", "opus"),
        )
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    writer
        .record_review_session(
            session(first, SessionRole::Reviewer, "opus"),
            request("head of the first task alone", "opus"),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn a_combined_review_does_not_count_when_it_ran_on_a_joined_tasks_builder_model() {
    let fixture = Fixture::new().await;
    let [first, second, _] = fixture.tasks[..] else {
        unreachable!("three tasks");
    };
    fixture.session(first, "swe-2").await;
    fixture.session(second, "opus").await;
    fixture.open(fixture.joined(2, "combined")).await;
    let writer = fixture.store.writer();
    let reviewer = session(first, SessionRole::Reviewer, "sonnet");
    let id = reviewer.id;
    writer
        .record_review_session(reviewer, request("combined", "sonnet"))
        .await
        .unwrap();
    writer
        .record_session_model_identity(id, "opus")
        .await
        .unwrap();
    let refused = writer
        .record_review(id, ReviewVerdict::LooksGood, "fine".to_owned(), Vec::new())
        .await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
}

#[tokio::test]
async fn closing_a_batch_leaves_its_tasks_waiting() {
    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    let writer = fixture.store.writer();
    assert!(writer.close_merge_batch(batch.id, "not now").await.unwrap());
    assert!(!writer.close_merge_batch(batch.id, "not now").await.unwrap());
    assert_eq!(fixture.on_card(&card).state, BatchState::Replaced);
    let reader = fixture.store.reader().unwrap();
    let task = reader.task(fixture.tasks[0]).unwrap().unwrap();
    assert_eq!(task.state, TaskState::Waiting);
}

#[tokio::test]
async fn every_pull_request_batch_of_a_target_is_remembered_with_the_tasks_it_left_out() {
    let fixture = Fixture::new().await;
    fixture.open(fixture.joined(2, "landing")).await;
    let mut first = fixture.joined(3, "combined");
    first.finish_mode = FinishMode::PullRequest;
    first.tasks[2].left_out = Some("conflict".to_owned());
    let expected = first.tasks.clone();
    let batch = fixture.open(first).await;
    let writer = fixture.store.writer();
    assert!(writer.close_merge_batch(batch.id, "not now").await.unwrap());
    let mut other = fixture.joined(2, "other");
    other.finish_mode = FinishMode::PullRequest;
    other.change.base = "release".to_owned();
    let on_release = other.tasks.clone();
    fixture.open(other).await;

    let reader = fixture.store.reader().unwrap();
    let batched = |base| reader.tasks_ever_batched(fixture.project.id, base).unwrap();
    assert_eq!(batched("main"), expected);
    assert_eq!(batched("release"), on_release);
    assert!(batched("develop").is_empty());
}

#[tokio::test]
async fn an_answered_card_keeps_its_batch_until_the_answer_is_carried_out() {
    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    let writer = fixture.store.writer();
    writer.answer_decision(card.id, "land", None).await.unwrap();

    assert!(!writer.close_merge_batch(batch.id, "not now").await.unwrap());
    let replaced = writer
        .open_merge_batch(fixture.joined(3, "wider"), "changed")
        .await
        .unwrap();
    assert_eq!(replaced, None);
    assert_eq!(fixture.on_card(&card).state, BatchState::Open);

    writer
        .record_merge_batch_refused(batch.id, None, "the target moved")
        .await
        .unwrap();
    fixture.open(fixture.joined(3, "wider")).await;
}

#[tokio::test]
async fn an_answered_card_is_replaced_once_a_task_on_it_is_finished() {
    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    let writer = fixture.store.writer();
    writer.answer_decision(card.id, "land", None).await.unwrap();
    writer
        .transition_task(fixture.tasks[1], TaskState::Cancelled, None)
        .await
        .unwrap();
    assert!(writer.close_merge_batch(batch.id, "not now").await.unwrap());
    assert_eq!(fixture.on_card(&card).state, BatchState::Replaced);
}

#[tokio::test]
async fn a_combined_review_is_marked_in_every_state_of_its_batch() {
    for end in [
        BatchState::Open,
        BatchState::Landed,
        BatchState::Refused,
        BatchState::Replaced,
    ] {
        let fixture = Fixture::new().await;
        let [first, second, _] = fixture.tasks[..] else {
            unreachable!("three tasks");
        };
        for task_id in [first, second] {
            fixture.session(task_id, "swe-2").await;
            fixture.review(task_id, &format!("head-{task_id}")).await;
        }
        let batch = fixture.open(fixture.joined(2, "combined")).await;
        fixture.review(first, "combined").await;
        let card = fixture.post(&batch).await.unwrap();
        let writer = fixture.store.writer();
        match end {
            BatchState::Open => {}
            BatchState::Landed => writer.record_merge_batch_landed(batch.id).await.unwrap(),
            BatchState::Refused => writer
                .record_merge_batch_refused(batch.id, None, "the target moved")
                .await
                .unwrap(),
            BatchState::Replaced => {
                assert!(writer.close_merge_batch(batch.id, "not now").await.unwrap());
            }
        }
        assert_eq!(fixture.on_card(&card).state, end);
        assert_eq!(fixture.combined_marks(first), [false, false, true, true]);
        assert_eq!(fixture.combined_marks(second), [false, false]);
    }
}

fn move_start() -> MoveStart {
    MoveStart {
        base: "main".to_owned(),
        head: "a".repeat(40),
        start: "a".repeat(40),
        commit: "b".repeat(40),
        to: None,
    }
}

#[tokio::test]
async fn a_shared_card_cannot_land_while_any_task_on_it_moves_to_another_computer() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let batch = fixture.open(fixture.joined(3, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    let moving = fixture.tasks[1];
    writer.start_move(moving, move_start()).await.unwrap();

    let refused = writer.answer_decision(card.id, "land", None).await;

    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    assert_eq!(fixture.on_card(&card).state, BatchState::Open);
    writer.stop_move(moving, "the work changed").await.unwrap();
    writer.answer_decision(card.id, "land", None).await.unwrap();
}

#[tokio::test]
async fn a_task_does_not_move_while_the_shared_land_is_carried_out() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    writer.answer_decision(card.id, "land", None).await.unwrap();

    for landed in [false, true] {
        if landed {
            writer.record_merge_batch_landed(batch.id).await.unwrap();
        }
        for task_id in &fixture.tasks[..2] {
            let refused = writer.start_move(*task_id, move_start()).await;
            assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
        }
    }
    writer
        .start_move(fixture.tasks[2], move_start())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_task_that_moves_or_moved_is_never_offered_on_a_shared_card() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let batch = fixture.open(fixture.joined(3, "combined")).await;
    let card = fixture.post(&batch).await.unwrap();
    let moving = fixture.tasks[2];
    writer.start_move(moving, move_start()).await.unwrap();
    let offer = async |new| writer.open_merge_batch(new, "changed").await.unwrap();

    assert!(offer(fixture.joined(3, "second")).await.is_none());
    assert_eq!(fixture.on_card(&card).state, BatchState::Open);
    writer
        .record_moved_away(
            moving,
            "acme/demo".to_owned(),
            "refs/kept".to_owned(),
            None,
            "Moved: three".to_owned(),
            String::new(),
        )
        .await
        .unwrap();

    assert_eq!(fixture.on_card(&card).state, BatchState::Replaced);
    let reader = fixture.store.reader().unwrap();
    let card = reader.card(card.id).unwrap().unwrap();
    assert!(card.body_html.contains("moved to another computer"));
    assert!(offer(fixture.joined(3, "third")).await.is_none());
    assert!(offer(fixture.joined(2, "fourth")).await.is_some());
}

async fn pressed_for_pull_requests(fixture: &Fixture) -> (MergeBatch, Card, Vec<Card>) {
    let writer = fixture.store.writer();
    let decision = || CardShape::Decision {
        options: vec![DecisionOption {
            id: "merge".to_owned(),
            label: "Merge".to_owned(),
            recommended: true,
        }],
        answer: None,
        expired_at_ms: None,
    };
    let mut own = Vec::new();
    for task_id in &fixture.tasks {
        let card = writer
            .emit_card_without_resume(*task_id, "Merge?", "<p>one</p>", decision())
            .await
            .unwrap();
        own.push(card);
    }
    let batch = fixture
        .open(NewMergeBatch {
            finish_mode: FinishMode::PullRequest,
            ..fixture.joined(2, "combined")
        })
        .await;
    let card = writer
        .post_merge_batch_card(batch.id, "Merge together?", "<p>all</p>", decision())
        .await
        .unwrap()
        .unwrap();
    (batch, card, own)
}

#[tokio::test]
async fn one_press_answers_only_the_cards_of_the_joined_tasks_and_tells_the_assistant_once() {
    let fixture = Fixture::new().await;
    let (batch, shared, own) = pressed_for_pull_requests(&fixture).await;
    let writer = fixture.store.writer();
    let early = writer.answer_card_in_batch(batch.id, own[0].id, "merge");
    assert!(
        matches!(early.await, Err(Error::Invalid(_))),
        "no press yet"
    );

    writer
        .answer_decision(shared.id, "merge", None)
        .await
        .unwrap();
    let told = fixture.waiting_for_the_assistant();
    for card in &own[..2] {
        let answered = writer
            .answer_card_in_batch(batch.id, card.id, "merge")
            .await
            .unwrap();
        assert!(matches!(
            answered.shape,
            CardShape::Decision {
                answer: Some(_),
                ..
            }
        ));
    }
    let outside = writer.answer_card_in_batch(batch.id, own[2].id, "merge");
    assert!(matches!(outside.await, Err(Error::Invalid(_))));
    assert_eq!(told, 1);
    assert_eq!(fixture.waiting_for_the_assistant(), told);
}

#[tokio::test]
async fn a_pressed_batch_of_pull_requests_stays_while_its_first_tasks_finish() {
    let fixture = Fixture::new().await;
    let (batch, shared, _) = pressed_for_pull_requests(&fixture).await;
    let writer = fixture.store.writer();
    writer
        .answer_decision(shared.id, "merge", None)
        .await
        .unwrap();
    writer
        .transition_task(fixture.tasks[0], TaskState::Cancelled, None)
        .await
        .unwrap();

    assert!(!writer.close_merge_batch(batch.id, "not now").await.unwrap());
    assert_eq!(fixture.on_card(&shared).state, BatchState::Open);
}

#[tokio::test]
async fn a_batch_of_pull_requests_ends_once_together_with_its_note() {
    for (all_merged, state) in [(true, BatchState::Landed), (false, BatchState::Refused)] {
        let fixture = Fixture::new().await;
        let (batch, shared, _) = pressed_for_pull_requests(&fixture).await;
        let note = ClosingNote {
            task_id: fixture.tasks[1],
            title: "1 of 2 merged".to_owned(),
            body_html: "<p>why</p>".to_owned(),
        };
        let writer = fixture.store.writer();
        for _ in 0..2 {
            writer
                .end_pull_request_batch(batch.id, all_merged, Some(note.clone()))
                .await
                .unwrap();
        }
        assert_eq!(fixture.on_card(&shared).state, state);
        let cards = fixture
            .store
            .reader()
            .unwrap()
            .cards(fixture.tasks[1])
            .unwrap();
        let notes = cards
            .iter()
            .filter(|card| card.title == note.title && card.shape == CardShape::Note)
            .count();
        assert_eq!(notes, 1);
    }

    let fixture = Fixture::new().await;
    let batch = fixture.open(fixture.joined(2, "combined")).await;
    let writer = fixture.store.writer();
    let landing = writer.end_pull_request_batch(batch.id, true, None);
    assert!(matches!(landing.await, Err(Error::Invalid(_))));
}

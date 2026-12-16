#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_app::{AppState, answer_card, demo_arrival, snapshot, submit_text};
use crewdeck_types::{AnswerCard, CardShape, SubmitText, TaskEventKind, TaskId, TaskState};
use tempfile::TempDir;

struct Fixture {
    state: AppState,
    arrival_task: TaskId,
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
    let (state, arrival_task) = AppState::demo(&dir.path().join("demo")).await.unwrap();
    Fixture {
        state,
        arrival_task,
        _dir: dir,
    }
}

#[tokio::test]
async fn demo_seed_builds_the_expected_fleet() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    assert_eq!(snap.projects.len(), 1);
    assert_eq!(snap.projects[0].name, "crewdeck");
    let count = |wanted: TaskState| {
        snap.tasks
            .iter()
            .filter(|task| task.state == wanted)
            .count()
    };
    assert_eq!(count(TaskState::Waiting), 2);
    assert_eq!(count(TaskState::Running), 3);
    assert_eq!(count(TaskState::Queued), 2);
    assert_eq!(count(TaskState::Done), 1);
    assert_eq!(snap.open_cards.len(), 2);
    let first = &snap.open_cards[0];
    assert_eq!(first.title, "Merge the message inbox?");
    let CardShape::Decision { options, .. } = &first.shape else {
        panic!("first card must be a decision");
    };
    assert_eq!(
        options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["merge", "show-pr", "not-now"]
    );
    assert!(options[0].recommended);
    assert!(!options[1].recommended);
    assert!(!options[2].recommended);
    assert!(!snap.activity.is_empty());
    assert!(matches!(snap.open_cards[1].shape, CardShape::Note));
}

#[tokio::test]
async fn demo_arrival_moves_a_running_task_to_waiting_with_a_new_card() {
    let state = seeded().await;
    let before = snapshot(&state).await.unwrap();
    demo_arrival(&state.store, state.arrival_task)
        .await
        .unwrap();
    let after = snapshot(&state).await.unwrap();
    let count = |snap: &crewdeck_types::Snapshot, wanted: TaskState| {
        snap.tasks
            .iter()
            .filter(|task| task.state == wanted)
            .count()
    };
    assert_eq!(
        count(&after, TaskState::Running),
        count(&before, TaskState::Running) - 1
    );
    assert_eq!(
        count(&after, TaskState::Waiting),
        count(&before, TaskState::Waiting) + 1
    );
    assert_eq!(after.open_cards.len(), before.open_cards.len() + 1);
    let arrived = after.open_cards.last().unwrap();
    assert_eq!(arrived.title, "Show counts in the project switcher?");
    let CardShape::Decision { options, .. } = &arrived.shape else {
        panic!("arrival card must be a decision");
    };
    assert!(options[0].recommended);
    assert!(after.last_seq > before.last_seq);
}

#[tokio::test]
async fn submit_text_creates_a_task_with_a_cut_title() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let project = snap.projects[0].id;
    let tasks_before = snap.tasks.len();

    let long_line = "x".repeat(120);
    let (task, last_seq) = submit_text(
        &state,
        SubmitText {
            project_id: project,
            text: format!("{long_line}\nrest of the brief"),
        },
    )
    .await
    .unwrap();
    assert_eq!(task.title.chars().count(), 80);
    assert!(task.title.ends_with("..."));
    assert_eq!(task.brief, format!("{long_line}\nrest of the brief"));

    let (short, _) = submit_text(
        &state,
        SubmitText {
            project_id: project,
            text: "  short title\nmore  ".to_owned(),
        },
    )
    .await
    .unwrap();
    assert_eq!(short.title, "short title");
    assert_eq!(short.brief, "short title\nmore");

    let after = snapshot(&state).await.unwrap();
    assert_eq!(after.tasks.len(), tasks_before + 2);
    assert!(after.last_seq >= last_seq);
    let titles: Vec<_> = after
        .activity
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::Created { title } => Some(title.clone()),
            _ => None,
        })
        .collect();
    assert!(titles.iter().any(|title| title == "short title"));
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
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("empty"), "{}", err.message);
}

#[tokio::test]
async fn answer_card_handles_decisions_and_notes() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let decision = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Decision { .. }))
        .unwrap()
        .clone();
    let note = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Note))
        .unwrap()
        .clone();

    let err = answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("option"), "{}", err.message);

    let (answered, _) = answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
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
        &state,
        AnswerCard {
            card_id: note.id,
            option_id: Some("merge".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.message.contains("no option"), "{}", err.message);

    let (acknowledged, _) = answer_card(
        &state,
        AnswerCard {
            card_id: note.id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    assert!(acknowledged.resolved_at_ms.is_some());

    let after = snapshot(&state).await.unwrap();
    assert!(after.open_cards.is_empty());
    assert!(
        after
            .tasks
            .iter()
            .all(|task| task.state != TaskState::Waiting)
    );
    assert!(after.activity.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::DecisionAnswered { card_id, label, .. }
            if *card_id == decision.id && label == "Merge"
    )));
}

#[tokio::test]
async fn demo_arrival_lands_on_the_switcher_task_after_an_answer() {
    let state = seeded().await;
    let snap = snapshot(&state).await.unwrap();
    let decision = snap
        .open_cards
        .iter()
        .find(|card| matches!(card.shape, CardShape::Decision { .. }))
        .unwrap()
        .clone();
    answer_card(
        &state,
        AnswerCard {
            card_id: decision.id,
            option_id: Some("merge".to_owned()),
            note: None,
        },
    )
    .await
    .unwrap();

    demo_arrival(&state.store, state.arrival_task)
        .await
        .unwrap();

    let after = snapshot(&state).await.unwrap();
    let arrived = after
        .open_cards
        .iter()
        .find(|card| card.title == "Show counts in the project switcher?")
        .unwrap();
    let task = after
        .tasks
        .iter()
        .find(|task| task.id == arrived.task_id)
        .unwrap();
    assert_eq!(task.title, "Add the project switcher");
    assert_eq!(task.state, TaskState::Waiting);
    let answered = after
        .tasks
        .iter()
        .find(|task| task.id == decision.task_id)
        .unwrap();
    assert_eq!(answered.state, TaskState::Running);
}

#[tokio::test]
async fn a_second_demo_start_begins_from_a_fresh_seeded_store() {
    let dir = tempfile::tempdir().unwrap();
    let demo_dir = dir.path().join("demo");
    let (state, _) = AppState::demo(&demo_dir).await.unwrap();
    let fresh = snapshot(&state).await.unwrap();
    let project_id = fresh.projects[0].id;
    submit_text(
        &state,
        SubmitText {
            project_id,
            text: "left over from the last run".to_owned(),
        },
    )
    .await
    .unwrap();
    answer_card(
        &state,
        AnswerCard {
            card_id: fresh.open_cards[1].id,
            option_id: None,
            note: None,
        },
    )
    .await
    .unwrap();
    std::fs::write(demo_dir.join("stray.txt"), "stray").unwrap();
    state.store.close().await;
    drop(state);

    let (again, _) = AppState::demo(&demo_dir).await.unwrap();
    let reseeded = snapshot(&again).await.unwrap();
    assert_eq!(reseeded.projects.len(), 1);
    assert_eq!(reseeded.tasks.len(), fresh.tasks.len());
    assert_eq!(reseeded.open_cards.len(), fresh.open_cards.len());
    assert_eq!(reseeded.last_seq, fresh.last_seq);
    assert!(
        reseeded
            .tasks
            .iter()
            .all(|task| task.title != "left over from the last run")
    );
    assert!(!demo_dir.join("stray.txt").exists());
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{Error, ShareError, Store};
use crewdeck_types::{Card, CardShape, DecisionOption, Task, TaskEventKind};
use rusqlite::Connection;
use tempfile::TempDir;

const URL: &str = "https://gist.github.com/someone/abc123";

fn open() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    (dir, store)
}

async fn new_task(store: &Store) -> Task {
    let writer = store.writer();
    let project = writer
        .create_project("harbor", "/repos/harbor")
        .await
        .unwrap();
    writer.create_task(project.id, "work", "").await.unwrap()
}

async fn note(store: &Store, task: &Task) -> Card {
    store
        .writer()
        .emit_card(task.id, "Findings", "<p>body</p>", CardShape::Note)
        .await
        .unwrap()
}

async fn turn_on(store: &Store, task: &Task) {
    store
        .writer()
        .set_project_share_cards(task.project_id, true)
        .await
        .unwrap();
}

async fn share(store: &Store, card: &Card) {
    let writer = store.writer();
    writer
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap();
    writer
        .finish_card_share(card.id, "abc123".to_owned(), URL.to_owned())
        .await
        .unwrap();
}

fn share_events(store: &Store, task: &Task) -> Vec<TaskEventKind> {
    store
        .reader()
        .unwrap()
        .events(task.id)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .filter(|kind| {
            matches!(
                kind,
                TaskEventKind::CardShared { .. } | TaskEventKind::CardLinkRemoved { .. }
            )
        })
        .collect()
}

#[tokio::test]
async fn sharing_is_off_until_it_is_turned_on_and_off_again_after_a_removal() {
    let (_dir, store) = open();
    let writer = store.writer();
    let project = writer
        .create_project("harbor", "/repos/harbor")
        .await
        .unwrap();
    assert!(!project.share_cards);

    let on = writer
        .set_project_share_cards(project.id, true)
        .await
        .unwrap();
    assert!(on.share_cards);
    assert!(store.reader().unwrap().projects().unwrap()[0].share_cards);

    writer.remove_project(project.id).await.unwrap();
    let again = writer
        .create_project("harbor", "/repos/harbor")
        .await
        .unwrap();
    assert_eq!(again.id, project.id);
    assert!(!again.share_cards);
}

#[tokio::test]
async fn a_card_is_not_shared_while_sharing_is_off() {
    let (_dir, store) = open();
    let task = new_task(&store).await;
    let card = note(&store, &task).await;

    let error = store
        .writer()
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::Share(ShareError::SharingOff)),
        "{error}"
    );
    assert!(store.reader().unwrap().shared_cards().unwrap().is_empty());
}

#[tokio::test]
async fn permission_and_merge_cards_are_never_shareable() {
    let (dir, store) = open();
    let task = new_task(&store).await;
    turn_on(&store, &task).await;
    let options = ["yes", "no"].map(|id| DecisionOption {
        id: id.to_owned(),
        label: id.to_owned(),
        recommended: false,
    });
    let card = store
        .writer()
        .emit_card(
            task.id,
            "Question",
            "<p>body</p>",
            CardShape::Decision {
                options: options.to_vec(),
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .unwrap();
    assert!(store.reader().unwrap().check_shareable(card.id).is_ok());
    let conn = Connection::open(dir.path().join("crewdeck.db")).unwrap();

    for purpose in ["permission", "merge"] {
        conn.execute("UPDATE cards SET purpose = ?1", [purpose])
            .unwrap();
        let error = store
            .writer()
            .begin_card_share(card.id, "someone".to_owned())
            .await
            .unwrap_err();
        assert!(
            matches!(error, Error::Share(ShareError::NotShareable)),
            "{purpose}: {error}"
        );
    }
}

#[tokio::test]
async fn a_shared_card_is_listed_until_its_link_is_removed() {
    let (_dir, store) = open();
    let task = new_task(&store).await;
    turn_on(&store, &task).await;
    let card = note(&store, &task).await;
    let writer = store.writer();

    writer
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap();
    let pending = store.reader().unwrap().shared_cards().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].url, None);
    let twice = writer
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap_err();
    assert!(
        matches!(twice, Error::Share(ShareError::AlreadyShared)),
        "{twice}"
    );
    assert!(share_events(&store, &task).is_empty());

    let shared = writer
        .finish_card_share(card.id, "abc123".to_owned(), URL.to_owned())
        .await
        .unwrap();
    assert_eq!(shared.url.as_deref(), Some(URL));
    assert_eq!(shared.title, "Findings");
    assert_eq!(shared.project_name, "harbor");
    assert_eq!(shared.account, "someone");
    let reader = store.reader().unwrap();
    assert_eq!(reader.shared_cards().unwrap(), [shared]);
    let stored = reader.card_share(card.id).unwrap().unwrap();
    assert_eq!(stored.remote_id.as_deref(), Some("abc123"));

    writer.forget_card_share(card.id).await.unwrap();
    assert!(store.reader().unwrap().shared_cards().unwrap().is_empty());
    assert_eq!(
        share_events(&store, &task),
        [
            TaskEventKind::CardShared { card_id: card.id },
            TaskEventKind::CardLinkRemoved { card_id: card.id },
        ]
    );
    share(&store, &card).await;
}

#[tokio::test]
async fn a_share_that_never_reached_github_leaves_no_event() {
    let (_dir, store) = open();
    let task = new_task(&store).await;
    turn_on(&store, &task).await;
    let card = note(&store, &task).await;
    let writer = store.writer();
    writer
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap();

    writer.forget_card_share(card.id).await.unwrap();

    assert!(store.reader().unwrap().shared_cards().unwrap().is_empty());
    assert!(share_events(&store, &task).is_empty());
    assert!(matches!(
        writer.forget_card_share(card.id).await.unwrap_err(),
        Error::NotFound { .. }
    ));
}

#[tokio::test]
async fn shared_cards_stay_listed_after_sharing_is_off_and_the_project_is_removed() {
    let (_dir, store) = open();
    let task = new_task(&store).await;
    turn_on(&store, &task).await;
    let card = note(&store, &task).await;
    share(&store, &card).await;
    let writer = store.writer();

    writer
        .set_project_share_cards(task.project_id, false)
        .await
        .unwrap();
    writer
        .transition_task(task.id, crewdeck_types::TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(task.project_id).await.unwrap();

    let reader = store.reader().unwrap();
    assert!(reader.projects().unwrap().is_empty());
    assert_eq!(reader.shared_cards().unwrap()[0].url.as_deref(), Some(URL));
}

#[tokio::test]
async fn a_database_from_before_sharing_opens_with_sharing_off() {
    const BEFORE: [&str; 29] = [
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
        include_str!("../migrations/0029_claude_models.sql"),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    {
        let conn = Connection::open(&path).unwrap();
        for migration in BEFORE {
            conn.execute_batch(migration).unwrap();
        }
        conn.pragma_update(None, "user_version", i64::try_from(BEFORE.len()).unwrap())
            .unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, name, repo_path, finish_mode, created_at_ms)
             VALUES ('018f3f3c-7f42-7000-8000-000000000001', 'harbor', '/repos/harbor', 'pullRequest', 1);",
        )
        .unwrap();
    }

    let store = Store::open(&path).unwrap();

    let reader = store.reader().unwrap();
    let project = reader.projects().unwrap().remove(0);
    assert_eq!(project.name, "harbor");
    assert!(!project.share_cards);
    assert!(reader.shared_cards().unwrap().is_empty());
}

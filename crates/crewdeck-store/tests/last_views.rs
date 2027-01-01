#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_store::{SavedView, Store};
use crewdeck_types::{
    CardId, CardPurpose, Computer, Conversation, LastView, NoticedCard, Snapshot, TaskId,
};
use tempfile::TempDir;

async fn with_computer() -> (TempDir, Store, Computer) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
    let computer = store
        .writer()
        .add_computer("mini".to_owned(), "mini".to_owned())
        .await
        .unwrap();
    (dir, store, computer)
}

fn view(last_seq: i64) -> LastView {
    LastView {
        snapshot: Snapshot {
            last_seq,
            projects: Vec::new(),
            tasks: Vec::new(),
            task_keys: Vec::new(),
            open_cards: Vec::new(),
            notice_marks: Vec::new(),
            activity: Vec::new(),
            exchange: None,
        },
        conversation: Conversation {
            messages: Vec::new(),
            cards: Vec::new(),
        },
    }
}

#[tokio::test]
async fn the_newest_view_is_kept_with_its_time_and_goes_with_its_computer() {
    let (_dir, store, computer) = with_computer().await;
    let writer = store.writer();
    assert!(store.reader().unwrap().last_views().unwrap().is_empty());
    let noticed = Some(vec![NoticedCard {
        mark: CardId::new(),
        task_id: TaskId::new(),
        purpose: CardPurpose::Merge,
    }]);
    for (seq, at_ms) in [(1, 10), (2, 20)] {
        writer
            .save_last_view(computer.id, Arc::new(view(seq)), noticed.clone(), at_ms)
            .await
            .unwrap();
    }
    assert_eq!(
        store.reader().unwrap().last_views().unwrap(),
        [SavedView {
            computer_id: computer.id,
            view: view(2),
            noticed,
            at_ms: 20,
        }]
    );

    writer.remove_computer(computer.id).await.unwrap();
    writer
        .save_last_view(computer.id, Arc::new(view(3)), None, 30)
        .await
        .unwrap();
    assert!(store.reader().unwrap().last_views().unwrap().is_empty());
}

#[tokio::test]
async fn a_saved_view_is_not_a_change_of_this_computer() {
    let (_dir, store, computer) = with_computer().await;
    let mut changes = store.subscribe_changes();
    changes.mark_unchanged();
    store
        .writer()
        .save_last_view(computer.id, Arc::new(view(1)), None, 10)
        .await
        .unwrap();
    assert!(!changes.has_changed().unwrap());
}

#[tokio::test]
async fn an_older_view_without_noticed_cards_still_loads() {
    let (dir, store, computer) = with_computer().await;
    let older = r#"{"snapshot":{"lastSeq":4,"projects":[],"tasks":[],"taskKeys":[],"openCards":[],"activity":[],"exchange":null},"conversation":{"messages":[],"cards":[]}}"#;
    rusqlite::Connection::open(dir.path().join("crewdeck.db"))
        .unwrap()
        .execute(
            "UPDATE computers SET last_view = ?1, last_view_at_ms = 5",
            [older],
        )
        .unwrap();
    assert_eq!(
        store.reader().unwrap().last_views().unwrap(),
        [SavedView {
            computer_id: computer.id,
            view: view(4),
            noticed: None,
            at_ms: 5,
        }]
    );
}

#[tokio::test]
async fn a_view_that_another_version_wrote_is_left_out() {
    let (dir, store, computer) = with_computer().await;
    rusqlite::Connection::open(dir.path().join("crewdeck.db"))
        .unwrap()
        .execute(
            "UPDATE computers SET last_view = '{\"older\":1}', last_view_at_ms = 5",
            [],
        )
        .unwrap();
    assert!(store.reader().unwrap().last_views().unwrap().is_empty());
    assert_eq!(store.reader().unwrap().computers().unwrap(), [computer]);
}

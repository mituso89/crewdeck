#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_app::{
    AppState, CardWatch, MemorySecretStore, Notice, NoticeError, NoticeService, Notices,
    set_app_switch, settings,
};
use crewdeck_store::Store;
use crewdeck_types::{AppSwitch, CardShape, DecisionOption, SetAppSwitch, TaskId};
use tempfile::TempDir;

#[derive(Default)]
struct RecordingService {
    shown: Mutex<Vec<String>>,
    broken: AtomicBool,
}

impl NoticeService for RecordingService {
    fn check(&self) -> Result<(), NoticeError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(NoticeError("no service".to_owned()));
        }
        Ok(())
    }

    fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
        self.shown.lock().unwrap().push(notice.title.clone());
        self.check()
    }
}

struct Fixture {
    _dir: TempDir,
    state: AppState,
    service: Arc<RecordingService>,
    front: Arc<AtomicBool>,
    task: TaskId,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::open_with_parts(
            &dir.path().join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            std::collections::HashMap::new(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        let service = Arc::new(RecordingService::default());
        let shared: Arc<dyn NoticeService> = Arc::<RecordingService>::clone(&service);
        state.notices = Arc::new(Notices::new(shared));
        let writer = state.store.writer();
        let project = writer
            .create_project("harbor", "/repos/harbor")
            .await
            .unwrap();
        let task = writer.create_task(project.id, "work", "").await.unwrap();
        Self {
            _dir: dir,
            state,
            service,
            front: Arc::new(AtomicBool::new(false)),
            task: task.id,
        }
    }

    async fn watch(&self) {
        let cards = CardWatch::start(
            Arc::clone(&self.state.store),
            Arc::clone(&self.state.notices),
        )
        .await;
        let front = Arc::clone(&self.front);
        tokio::spawn(cards.run(move || front.load(Ordering::SeqCst)));
    }

    async fn post(&self, title: &str) {
        self.state
            .store
            .writer()
            .emit_card(
                self.task,
                title,
                "<p>secret body</p>",
                CardShape::Decision {
                    options: ["a", "b"]
                        .map(|id| DecisionOption {
                            id: id.to_owned(),
                            label: id.to_owned(),
                            recommended: false,
                        })
                        .to_vec(),
                    answer: None,
                    expired_at_ms: None,
                },
            )
            .await
            .unwrap();
        wait_until(&self.state.store, |store| {
            store
                .reader()
                .unwrap()
                .unnoticed_cards()
                .unwrap()
                .is_empty()
        })
        .await;
    }

    async fn shown(&self, count: usize) -> Vec<String> {
        wait_until(&self.service, |service| {
            service.shown.lock().unwrap().len() >= count
        })
        .await;
        self.service.shown.lock().unwrap().clone()
    }
}

async fn wait_until<T>(subject: &T, ready: impl Fn(&T) -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !ready(subject) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_new_card_is_notified_once_while_the_window_is_not_in_front() {
    let fixture = Fixture::new().await;
    fixture.watch().await;
    fixture.post("First?").await;
    fixture.post("Second?").await;
    assert_eq!(
        fixture.shown(2).await,
        ["HA-1: First?".to_owned(), "HA-1: Second?".to_owned()]
    );
}

#[tokio::test]
async fn a_card_that_arrives_in_front_is_not_notified_later() {
    let fixture = Fixture::new().await;
    fixture.watch().await;
    fixture.front.store(true, Ordering::SeqCst);
    fixture.post("Seen in the window?").await;
    fixture.front.store(false, Ordering::SeqCst);
    fixture.post("New?").await;
    assert_eq!(fixture.shown(1).await, ["HA-1: New?".to_owned()]);
}

#[tokio::test]
async fn cards_already_waiting_at_startup_are_not_notified() {
    let fixture = Fixture::new().await;
    let store: &Store = &fixture.state.store;
    let writer = store.writer();
    for title in ["Old one?", "Old two?"] {
        writer
            .emit_card(
                fixture.task,
                title,
                "<p>body</p>",
                CardShape::Decision {
                    options: ["a", "b"]
                        .map(|id| DecisionOption {
                            id: id.to_owned(),
                            label: id.to_owned(),
                            recommended: false,
                        })
                        .to_vec(),
                    answer: None,
                    expired_at_ms: None,
                },
            )
            .await
            .unwrap();
    }
    fixture.watch().await;
    fixture.post("New?").await;
    assert_eq!(fixture.shown(1).await, ["HA-1: New?".to_owned()]);
}

#[tokio::test]
async fn a_card_posted_while_switched_off_is_not_notified_after_switching_on() {
    let fixture = Fixture::new().await;
    fixture.watch().await;
    for (on, title) in [(false, "Quiet?"), (true, "Loud?")] {
        let view = set_app_switch(
            &fixture.state,
            SetAppSwitch {
                switch: AppSwitch::NotifyCards,
                on,
            },
        )
        .await
        .unwrap();
        assert_eq!(view.notify_cards, on);
        fixture.post(title).await;
    }
    assert_eq!(fixture.shown(1).await, ["HA-1: Loud?".to_owned()]);
}

#[tokio::test]
async fn a_failing_service_is_reported_in_settings_and_leaves_the_cards_alone() {
    let fixture = Fixture::new().await;
    fixture.watch().await;
    fixture.service.broken.store(true, Ordering::SeqCst);
    fixture.post("First?").await;
    fixture.shown(1).await;
    wait_until(&fixture.state.notices, |notices| notices.unavailable()).await;
    assert!(
        settings(&fixture.state)
            .await
            .unwrap()
            .notifications_unavailable
    );
    let open = fixture.state.store.reader().unwrap().open_cards().unwrap();
    assert_eq!(open.len(), 1);

    fixture.service.broken.store(false, Ordering::SeqCst);
    fixture.state.notices.check().await;
    assert!(
        !settings(&fixture.state)
            .await
            .unwrap()
            .notifications_unavailable
    );
    fixture.post("Second?").await;
    assert_eq!(
        fixture.shown(2).await,
        ["HA-1: First?".to_owned(), "HA-1: Second?".to_owned()]
    );
}

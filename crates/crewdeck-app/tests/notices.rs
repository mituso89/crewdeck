#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crewdeck_app::{
    AppState, CardWatch, Notice, NoticeError, NoticeService, Notices, check_notifications,
};
use crewdeck_core::MemorySecretStore;
use crewdeck_store::Store;
use crewdeck_types::{
    AppSwitch, CardShape, CommandError, CoreCommand, DecisionOption, SetAppSwitch, SettingsView,
    TaskId,
};
use tempfile::TempDir;

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

async fn open_settings(state: &AppState) -> Result<SettingsView, CommandError> {
    check_notifications(state);
    settings(state).await
}

core_calls! {
    set_app_switch(input: SetAppSwitch) -> Settings(SettingsView) = CoreCommand::SetAppSwitch(input);
    settings() -> Settings(SettingsView) = CoreCommand::Settings;
}

const HANG_LIMIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct RecordingService {
    shown: Mutex<Vec<String>>,
    broken: AtomicBool,
    checkable: AtomicBool,
    hanging: AtomicBool,
}

impl NoticeService for RecordingService {
    fn check(&self) -> Option<Result<(), NoticeError>> {
        let started = Instant::now();
        while self.hanging.load(Ordering::SeqCst) && started.elapsed() < HANG_LIMIT {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.checkable.load(Ordering::SeqCst).then(|| self.answer())
    }

    fn show(&self, notice: &Notice) -> Result<(), NoticeError> {
        self.shown.lock().unwrap().push(notice.title.clone());
        self.answer()
    }
}

impl RecordingService {
    fn answer(&self) -> Result<(), NoticeError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(NoticeError::no_service(&"no service"));
        }
        Ok(())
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
        let service = Arc::new(RecordingService::default());
        let shared: Arc<dyn NoticeService> = Arc::<RecordingService>::clone(&service);
        let state = AppState::open_with_notices(
            &dir.path().join("crewdeck.db"),
            Arc::new(MemorySecretStore::default()),
            std::collections::HashMap::new(),
            dir.path().to_path_buf(),
            Arc::new(Notices::new(shared)),
        )
        .unwrap();
        let writer = state.core.store.writer();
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
            Arc::clone(&self.state.core.store),
            Arc::clone(&self.state.notices),
        )
        .await;
        let front = Arc::clone(&self.front);
        tokio::spawn(cards.run(move || front.load(Ordering::SeqCst)));
    }

    async fn post(&self, title: &str) {
        self.state
            .core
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
        wait_until(&self.state.core.store, |store| {
            store
                .reader()
                .unwrap()
                .unnoticed_cards()
                .unwrap()
                .is_empty()
        })
        .await;
    }

    async fn fail_a_notification(&self) {
        self.watch().await;
        self.service.broken.store(true, Ordering::SeqCst);
        self.post("Lost?").await;
        wait_until(&self.state.notices, |notices| notices.problem().is_some()).await;
    }

    async fn reported_unavailable(&self) -> bool {
        settings(&self.state)
            .await
            .unwrap()
            .notification_problem
            .is_some()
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
    let store: &Store = &fixture.state.core.store;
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
async fn a_failed_notification_stays_reported_until_one_is_sent() {
    let fixture = Fixture::new().await;
    fixture.fail_a_notification().await;
    let open = fixture
        .state
        .core
        .store
        .reader()
        .unwrap()
        .open_cards()
        .unwrap();
    assert_eq!(open.len(), 1);

    fixture.service.broken.store(false, Ordering::SeqCst);
    assert!(
        open_settings(&fixture.state)
            .await
            .unwrap()
            .notification_problem
            .is_some()
    );
    fixture.state.notices.check().await;
    assert!(fixture.reported_unavailable().await);

    fixture.post("Sent?").await;
    assert_eq!(
        fixture.shown(2).await,
        ["HA-1: Lost?".to_owned(), "HA-1: Sent?".to_owned()]
    );
    wait_until(&fixture.state.notices, |notices| {
        notices.problem().is_none()
    })
    .await;
    assert!(!fixture.reported_unavailable().await);
}

#[tokio::test]
async fn opening_settings_announces_what_a_real_check_finds() {
    let fixture = Fixture::new().await;
    fixture.service.checkable.store(true, Ordering::SeqCst);
    let mut changes = fixture.state.notices.subscribe();
    for unavailable in [true, false] {
        fixture.service.broken.store(unavailable, Ordering::SeqCst);
        open_settings(&fixture.state).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), changes.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(changes.borrow_and_update().is_some(), unavailable);
        assert_eq!(fixture.reported_unavailable().await, unavailable);
    }
}

#[tokio::test]
async fn a_hanging_check_neither_delays_settings_nor_changes_what_is_known() {
    let fixture = Fixture::new().await;
    fixture.service.checkable.store(true, Ordering::SeqCst);
    fixture.service.hanging.store(true, Ordering::SeqCst);
    let view = tokio::time::timeout(Duration::from_millis(800), open_settings(&fixture.state))
        .await
        .unwrap()
        .unwrap();
    assert!(view.notification_problem.is_none());
    let started = Instant::now();
    fixture.state.notices.check().await;
    assert!(started.elapsed() < HANG_LIMIT);
    assert!(!fixture.reported_unavailable().await);

    fixture.fail_a_notification().await;
    fixture.service.broken.store(false, Ordering::SeqCst);
    fixture.state.notices.check().await;
    assert!(fixture.reported_unavailable().await);
    fixture.service.hanging.store(false, Ordering::SeqCst);
}

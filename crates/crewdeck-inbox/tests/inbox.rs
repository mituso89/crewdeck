#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crewdeck_inbox::Inbox;
use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{
    AgentKind, AgentSessionId, Clock, InboxMessage, InboxMessageBody, InboxRecipient, ManualClock,
    SystemClock,
};
use tempfile::TempDir;
use tracing::span;

fn assistant() -> InboxRecipient {
    InboxRecipient::Assistant
}

async fn crew_recipient(store: &Store) -> InboxRecipient {
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    let task = writer
        .create_task(project.id, "work", "brief")
        .await
        .unwrap();
    let session = writer
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: AgentKind::Devin,
                model: Some("swe".to_owned()),
                mode: None,
                acp_session_id: "acp-1".to_owned(),
                worktree_path: None,
                role: crewdeck_types::SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    InboxRecipient::CrewSession {
        session_id: session.id,
    }
}

fn open_store(path: &Path, clock: &Arc<ManualClock>) -> Arc<Store> {
    Arc::new(Store::open_with_clock(path, Arc::<ManualClock>::clone(clock)).unwrap())
}

fn user_text(message: &InboxMessage) -> &str {
    match &message.body {
        InboxMessageBody::UserText { text, .. } => text,
        other => panic!("expected user text, got {other:?}"),
    }
}

async fn wait_for_message(inbox: &Inbox, recipient: &InboxRecipient) -> InboxMessage {
    for _ in 0..200 {
        if let Some(message) = inbox.oldest_unacknowledged(recipient).await.unwrap() {
            return message;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("timed out waiting for an inbox message")
}

#[derive(Clone, Default)]
struct WarningCounter(Arc<AtomicUsize>);

impl WarningCounter {
    fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }

    async fn wait_for(&self, count: usize) {
        for _ in 0..400 {
            if self.count() >= count {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("timed out waiting for {count} warnings")
    }
}

impl tracing::Subscriber for WarningCounter {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::WARN {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

fn timer_payload(message: &InboxMessage) -> &str {
    match &message.body {
        InboxMessageBody::TimerFired { payload, .. } => payload,
        other => panic!("expected timer message, got {other:?}"),
    }
}

#[tokio::test]
async fn messages_are_delivered_per_recipient_in_fifo_order_with_explicit_ack() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let crew = crew_recipient(&store).await;
    let inbox = Inbox::new(store);

    inbox.post_user_text(assistant(), "one").await.unwrap();
    inbox.post_user_text(assistant(), "two").await.unwrap();
    inbox.post_user_text(crew.clone(), "crew").await.unwrap();

    let first = inbox.wait_for_message(&assistant()).await.unwrap();
    assert_eq!(user_text(&first), "one");
    assert_eq!(first.created_at_ms, 10_000);
    let repeated = inbox.wait_for_message(&assistant()).await.unwrap();
    assert_eq!(repeated.id, first.id);

    inbox.acknowledge(first.id).await.unwrap();
    let second = inbox.wait_for_message(&assistant()).await.unwrap();
    assert_eq!(user_text(&second), "two");
    assert!(second.seq > first.seq);

    let opening = inbox.oldest_unacknowledged(&crew).await.unwrap().unwrap();
    assert_eq!(user_text(&opening), "opening prompt");
    inbox.acknowledge(opening.id).await.unwrap();
    let crew_message = inbox.oldest_unacknowledged(&crew).await.unwrap().unwrap();
    assert_eq!(user_text(&crew_message), "crew");
}

#[tokio::test]
async fn waiting_for_a_message_wakes_when_one_is_posted() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let waiting_inbox = inbox.clone();
    let waiting = tokio::spawn(async move { waiting_inbox.wait_for_message(&assistant()).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(!waiting.is_finished());

    inbox.post_user_text(assistant(), "wake").await.unwrap();
    let message = waiting.await.unwrap().unwrap();
    assert_eq!(user_text(&message), "wake");
    store.close().await;
}

#[tokio::test]
async fn waiting_for_a_message_returns_when_the_store_closes() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let waiting_inbox = inbox.clone();
    let waiting = tokio::spawn(async move { waiting_inbox.wait_for_message(&assistant()).await });
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(!waiting.is_finished());

    store.close().await;
    let err = waiting.await.unwrap().unwrap_err();
    assert!(
        matches!(
            err,
            crewdeck_inbox::Error::Store(crewdeck_store::Error::Closed)
        ),
        "{err}"
    );
}

#[tokio::test]
async fn the_injected_clock_stamps_store_rows_and_acknowledges() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(42_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let project = store
        .writer()
        .create_project("clocked", "/repos/clocked")
        .await
        .unwrap();
    assert_eq!(project.created_at_ms, 42_000);

    let inbox = Inbox::new(Arc::clone(&store));
    let message = inbox.post_user_text(assistant(), "clocked").await.unwrap();
    assert_eq!(message.created_at_ms, 42_000);
    clock.advance_to(42_500);
    let acknowledged = inbox.acknowledge(message.id).await.unwrap();
    assert_eq!(acknowledged.acknowledged_at_ms, Some(42_500));
    store.close().await;
}

#[tokio::test]
async fn acknowledge_is_idempotent() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let message = inbox.post_user_text(assistant(), "ack").await.unwrap();

    let first = inbox.acknowledge(message.id).await.unwrap();
    let second = inbox.acknowledge(message.id).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(second.acknowledged_at_ms, Some(10_000));
    store.close().await;
}

#[tokio::test]
async fn unacknowledged_messages_are_delivered_again_after_reopen() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let clock = Arc::new(ManualClock::new(20_000));
    let message_id;

    {
        let store = open_store(&path, &clock);
        let inbox = Inbox::new(Arc::clone(&store));
        let message = inbox
            .post_user_text(assistant(), "survive restart")
            .await
            .unwrap();
        message_id = message.id;
        store.close().await;
    }

    {
        let store = open_store(&path, &clock);
        let inbox = Inbox::new(Arc::clone(&store));
        let redelivered = inbox.wait_for_message(&assistant()).await.unwrap();
        assert_eq!(redelivered.id, message_id);
        assert_eq!(user_text(&redelivered), "survive restart");
        inbox.acknowledge(redelivered.id).await.unwrap();
        store.close().await;
    }

    {
        let store = open_store(&path, &clock);
        let inbox = Inbox::new(Arc::clone(&store));
        assert!(
            inbox
                .oldest_unacknowledged(&assistant())
                .await
                .unwrap()
                .is_none()
        );
        store.close().await;
    }
}

#[tokio::test]
async fn a_timer_that_came_due_while_closed_fires_after_reopen() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let clock = Arc::new(ManualClock::new(1_000));

    {
        let store = open_store(&path, &clock);
        let inbox = Inbox::new(Arc::clone(&store));
        inbox
            .schedule_timer(assistant(), 2_000, "wake up")
            .await
            .unwrap();
        store.close().await;
    }

    clock.advance_to(3_000);

    {
        let store = open_store(&path, &clock);
        let inbox = Inbox::new(Arc::clone(&store));
        let driver = inbox.start_timer_driver();
        let message = wait_for_message(&inbox, &assistant()).await;
        match &message.body {
            InboxMessageBody::TimerFired { payload, .. } => {
                assert_eq!(payload, "wake up");
            }
            other => panic!("expected timer message, got {other:?}"),
        }
        assert_eq!(message.created_at_ms, 3_000);
        driver.shutdown().await.unwrap();
        store.close().await;
    }
}

#[tokio::test]
async fn due_timers_fire_in_wake_order_and_never_fire_twice() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));

    inbox
        .schedule_timer(assistant(), 2_500, "late")
        .await
        .unwrap();
    inbox
        .schedule_timer(assistant(), 2_000, "early")
        .await
        .unwrap();
    assert!(inbox.fire_due_timers().await.unwrap().is_empty());

    clock.advance_to(2_500);
    let fired = inbox.fire_due_timers().await.unwrap();
    assert_eq!(fired.len(), 2);
    assert_eq!(fired[0].timer.payload, "early");
    assert_eq!(fired[1].timer.payload, "late");
    assert!(inbox.fire_due_timers().await.unwrap().is_empty());
    clock.advance_to(3_000);
    assert!(inbox.fire_due_timers().await.unwrap().is_empty());

    let messages = inbox.unacknowledged(&assistant()).await.unwrap();
    let payloads: Vec<&str> = messages
        .iter()
        .map(|message| match &message.body {
            InboxMessageBody::TimerFired { payload, .. } => payload.as_str(),
            other => panic!("expected timer message, got {other:?}"),
        })
        .collect();
    assert_eq!(payloads, ["early", "late"]);
    store.close().await;
}

#[tokio::test]
async fn a_timer_scheduled_through_another_inbox_wakes_the_driver() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let driver_inbox = Inbox::new(Arc::clone(&store));
    let driver = driver_inbox.start_timer_driver();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;

    let scheduling_inbox = Inbox::new(Arc::clone(&store));
    scheduling_inbox
        .schedule_timer(assistant(), 1_500, "across instances")
        .await
        .unwrap();
    clock.advance_to(1_500);

    let message = wait_for_message(&driver_inbox, &assistant()).await;
    match &message.body {
        InboxMessageBody::TimerFired { payload, .. } => {
            assert_eq!(payload, "across instances");
        }
        other => panic!("expected timer message, got {other:?}"),
    }
    driver.shutdown().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn system_clock_reports_unix_time_and_returns_immediately_for_a_due_time() {
    let clock = SystemClock;
    let now = Clock::now_ms(&clock);
    assert!(now > 1_000_000_000_000);
    Clock::sleep_until(&clock, now).await;
    assert!(Clock::now_ms(&clock) >= now);
}

#[tokio::test]
async fn manual_clock_sleep_until_wakes_when_time_advances() {
    let clock = ManualClock::new(0);
    let sleeper = clock.clone();
    let waiting = tokio::spawn(async move {
        Clock::sleep_until(&sleeper, 500).await;
    });
    tokio::task::yield_now().await;
    assert!(!waiting.is_finished());
    clock.advance_to(500);
    waiting.await.unwrap();
}

#[tokio::test]
async fn crew_report_messages_carry_the_reporting_session() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let crew = crew_recipient(&store).await;
    let InboxRecipient::CrewSession { session_id } = crew else {
        unreachable!()
    };
    let inbox = Inbox::new(Arc::clone(&store));

    inbox
        .post_crew_report(assistant(), session_id, "finished")
        .await
        .unwrap();
    let message = inbox
        .oldest_unacknowledged(&assistant())
        .await
        .unwrap()
        .unwrap();
    match message.body {
        InboxMessageBody::CrewReport {
            session_id: reported,
            report,
        } => {
            assert_eq!(reported, session_id);
            assert_eq!(report, "finished");
        }
        other => panic!("expected crew report, got {other:?}"),
    }
    store.close().await;
}

#[tokio::test]
async fn messages_to_missing_crew_sessions_are_refused() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(10_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let missing = InboxRecipient::CrewSession {
        session_id: AgentSessionId::new(),
    };
    let err = inbox.post_user_text(missing, "hello").await.unwrap_err();
    assert!(err.to_string().contains("agent session"), "{err}");
    store.close().await;
}

#[tokio::test]
async fn the_timer_driver_retries_after_a_failed_fire_and_keeps_firing_later_timers() {
    let warnings = WarningCounter::default();
    let _subscriber = tracing::subscriber::set_default(warnings.clone());
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let clock = Arc::new(ManualClock::new(1_000));
    let store = open_store(&path, &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let fault = rusqlite::Connection::open(&path).unwrap();
    fault
        .execute_batch(
            "CREATE TRIGGER inject_fire_failure BEFORE UPDATE OF fired_at_ms ON timers
             BEGIN SELECT RAISE(ABORT, 'injected fire failure'); END;",
        )
        .unwrap();

    inbox
        .schedule_timer(assistant(), 1_500, "first")
        .await
        .unwrap();
    let driver = inbox.start_timer_driver();
    clock.advance_to(1_500);
    warnings.wait_for(1).await;
    assert!(
        inbox
            .oldest_unacknowledged(&assistant())
            .await
            .unwrap()
            .is_none()
    );

    fault
        .execute_batch("DROP TRIGGER inject_fire_failure;")
        .unwrap();
    clock.advance_to(2_499);
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        inbox
            .oldest_unacknowledged(&assistant())
            .await
            .unwrap()
            .is_none()
    );

    clock.advance_to(2_500);
    let first = wait_for_message(&inbox, &assistant()).await;
    assert_eq!(timer_payload(&first), "first");
    assert_eq!(first.created_at_ms, 2_500);
    inbox.acknowledge(first.id).await.unwrap();

    inbox
        .schedule_timer(assistant(), 3_000, "later")
        .await
        .unwrap();
    clock.advance_to(3_000);
    let later = wait_for_message(&inbox, &assistant()).await;
    assert_eq!(timer_payload(&later), "later");
    assert_eq!(later.created_at_ms, 3_000);
    assert_eq!(warnings.count(), 1);

    driver.shutdown().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn the_timer_driver_stops_quietly_when_the_store_closes() {
    let warnings = WarningCounter::default();
    let _subscriber = tracing::subscriber::set_default(warnings.clone());
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(1_000));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    inbox
        .schedule_timer(assistant(), 1_500, "never")
        .await
        .unwrap();
    let driver = inbox.start_timer_driver();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    store.close().await;
    clock.advance_to(1_500);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(warnings.count(), 0);
    driver.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn system_clock_sleep_until_waits_for_wall_time_not_the_runtime_timer() {
    let clock = SystemClock;
    let target = Clock::now_ms(&clock) + 50;
    Clock::sleep_until(&clock, target).await;
    assert!(Clock::now_ms(&clock) >= target);
}

fn utc_ms(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

async fn daily_schedule(store: &Store) -> crewdeck_types::ProjectId {
    let writer = store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    writer
        .create_schedule(
            project.id,
            "Dependencies",
            "update dependencies and open a PR",
            crewdeck_types::ScheduleRule::parse("daily", "09:00", "UTC").unwrap(),
        )
        .await
        .unwrap();
    project.id
}

fn scheduled_text(message: &InboxMessage) -> &str {
    match &message.body {
        InboxMessageBody::UserMessage { text, .. } => text,
        other => panic!("expected a scheduled user message, got {other:?}"),
    }
}

#[tokio::test]
async fn the_driver_runs_a_due_schedule_as_a_user_message() {
    let dir = TempDir::new().unwrap();
    let clock = Arc::new(ManualClock::new(utc_ms("2026-12-21T08:59:00Z")));
    let store = open_store(&dir.path().join("crewdeck.db"), &clock);
    daily_schedule(&store).await;
    let inbox = Inbox::new(Arc::clone(&store));
    let driver = inbox.start_timer_driver();
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    assert!(
        inbox
            .oldest_unacknowledged(&assistant())
            .await
            .unwrap()
            .is_none()
    );

    clock.advance_to(utc_ms("2026-12-21T09:00:00Z"));
    let message = wait_for_message(&inbox, &assistant()).await;
    assert_eq!(
        scheduled_text(&message),
        "update dependencies and open a PR"
    );
    assert_eq!(message.created_at_ms, utc_ms("2026-12-21T09:00:00Z"));
    driver.shutdown().await.unwrap();
    store.close().await;
}

#[tokio::test]
async fn the_driver_catches_up_a_missed_schedule_once_at_startup() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let clock = Arc::new(ManualClock::new(utc_ms("2026-12-21T08:00:00Z")));
    {
        let store = open_store(&path, &clock);
        daily_schedule(&store).await;
        store.close().await;
    }
    clock.advance_to(utc_ms("2026-12-25T12:00:00Z"));

    let store = open_store(&path, &clock);
    let inbox = Inbox::new(Arc::clone(&store));
    let driver = inbox.start_timer_driver();
    let message = wait_for_message(&inbox, &assistant()).await;
    assert_eq!(
        scheduled_text(&message),
        "update dependencies and open a PR"
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(inbox.unacknowledged(&assistant()).await.unwrap().len(), 1);
    let schedules = store.reader().unwrap().schedules().unwrap();
    assert_eq!(
        schedules[0].next_run_at_ms,
        Some(utc_ms("2026-12-26T09:00:00Z"))
    );
    driver.shutdown().await.unwrap();
    store.close().await;
}

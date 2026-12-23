#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

use std::path::Path;
use std::sync::Arc;

use crewdeck_store::{Error, Store};
use crewdeck_types::{
    FiredTimer, InboxMessageBody, ManualClock, ProjectId, Schedule, ScheduleRule,
};
use tempfile::TempDir;

const MONDAY_0800: &str = "2026-12-21T08:00:00Z";

fn ms(text: &str) -> i64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

fn open(path: &Path, at: &str) -> (Store, ManualClock) {
    let clock = ManualClock::new(ms(at));
    let store = Store::open_with_clock(path, Arc::new(clock.clone())).unwrap();
    (store, clock)
}

fn weekdays_at_nine() -> ScheduleRule {
    ScheduleRule::parse("weekdays", "09:00", "UTC").unwrap()
}

async fn project(store: &Store) -> ProjectId {
    store
        .writer()
        .create_project("demo", "/repos/demo")
        .await
        .unwrap()
        .id
}

async fn create(store: &Store, project_id: ProjectId) -> Schedule {
    store
        .writer()
        .create_schedule(
            project_id,
            "Dependencies",
            "update dependencies and open a PR",
            weekdays_at_nine(),
        )
        .await
        .unwrap()
}

fn listed(store: &Store) -> Vec<Schedule> {
    store.reader().unwrap().schedules().unwrap()
}

fn user_message(fired: &FiredTimer) -> (ProjectId, &str) {
    match &fired.message.body {
        InboxMessageBody::UserMessage {
            project_id, text, ..
        } => (*project_id, text),
        other => panic!("expected a user message, got {other:?}"),
    }
}

#[tokio::test]
async fn a_new_schedule_waits_for_its_first_local_time() {
    let dir = TempDir::new().unwrap();
    let (store, _clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    assert_eq!(schedule.name, "Dependencies");
    assert!(!schedule.paused);
    assert_eq!(schedule.last_run_at_ms, None);
    assert_eq!(schedule.next_run_at_ms, Some(ms("2026-12-21T09:00:00Z")));
    assert_eq!(listed(&store), vec![schedule]);
    assert!(store.writer().fire_due_timers().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_due_run_posts_the_text_as_a_user_message_and_moves_on() {
    let dir = TempDir::new().unwrap();
    let (store, clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    clock.advance_to(ms("2026-12-21T09:00:00Z"));
    let fired = store.writer().fire_due_timers().await.unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(
        user_message(&fired[0]),
        (project_id, "update dependencies and open a PR")
    );
    let after = store
        .reader()
        .unwrap()
        .schedule(schedule.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.last_run_at_ms, Some(ms("2026-12-21T09:00:00Z")));
    assert_eq!(after.next_run_at_ms, Some(ms("2026-12-22T09:00:00Z")));
    let pending = store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&crewdeck_types::InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(pending, vec![fired[0].message.clone()]);
}

#[tokio::test]
async fn schedules_last_across_a_store_reopen() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let (store, _clock) = open(&path, MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    store.close().await;
    drop(store);

    let (store, clock) = open(&path, "2026-12-21T08:30:00Z");
    assert_eq!(listed(&store), vec![schedule.clone()]);
    clock.advance_to(ms("2026-12-21T09:00:00Z"));
    assert_eq!(store.writer().fire_due_timers().await.unwrap().len(), 1);
}

#[tokio::test]
async fn runs_missed_while_closed_fire_exactly_once_on_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let (store, _clock) = open(&path, MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    store.close().await;
    drop(store);

    let (store, clock) = open(&path, "2026-12-24T12:00:00Z");
    let fired = store.writer().fire_due_timers().await.unwrap();
    assert_eq!(fired.len(), 1);
    assert_eq!(user_message(&fired[0]).0, project_id);
    assert!(store.writer().fire_due_timers().await.unwrap().is_empty());
    let after = store
        .reader()
        .unwrap()
        .schedule(schedule.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.last_run_at_ms, Some(ms("2026-12-24T12:00:00Z")));
    assert_eq!(after.next_run_at_ms, Some(ms("2026-12-25T09:00:00Z")));

    clock.advance_to(ms("2026-12-25T09:00:00Z"));
    assert_eq!(store.writer().fire_due_timers().await.unwrap().len(), 1);
}

#[tokio::test]
async fn pausing_stops_runs_and_resuming_does_not_back_fill() {
    let dir = TempDir::new().unwrap();
    let (store, clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    let writer = store.writer();

    let paused = writer.set_schedule_paused(schedule.id, true).await.unwrap();
    assert!(paused.paused);
    assert_eq!(paused.next_run_at_ms, None);
    assert_eq!(
        writer.set_schedule_paused(schedule.id, true).await.unwrap(),
        paused
    );

    clock.advance_to(ms("2026-12-23T12:00:00Z"));
    assert!(writer.fire_due_timers().await.unwrap().is_empty());

    let resumed = writer
        .set_schedule_paused(schedule.id, false)
        .await
        .unwrap();
    assert!(!resumed.paused);
    assert_eq!(resumed.next_run_at_ms, Some(ms("2026-12-24T09:00:00Z")));
    assert!(writer.fire_due_timers().await.unwrap().is_empty());

    clock.advance_to(ms("2026-12-24T09:00:00Z"));
    assert_eq!(writer.fire_due_timers().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_paused_schedule_stays_paused_across_a_reopen() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("crewdeck.db");
    let (store, _clock) = open(&path, MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    store
        .writer()
        .set_schedule_paused(schedule.id, true)
        .await
        .unwrap();
    store.close().await;
    drop(store);

    let (store, _clock) = open(&path, "2026-12-28T12:00:00Z");
    assert!(store.writer().fire_due_timers().await.unwrap().is_empty());
    let listed = listed(&store);
    assert_eq!(listed.len(), 1);
    assert!(listed[0].paused);
}

#[tokio::test]
async fn deleting_removes_future_runs_and_leaves_past_tasks() {
    let dir = TempDir::new().unwrap();
    let (store, clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    let writer = store.writer();
    clock.advance_to(ms("2026-12-21T09:00:00Z"));
    let fired = writer.fire_due_timers().await.unwrap();
    let (task, _) = writer
        .create_task_from_message(
            project_id,
            "Update dependencies",
            "update dependencies and open a PR",
            fired[0].message.id,
            None,
        )
        .await
        .unwrap();

    writer.delete_schedule(schedule.id).await.unwrap();
    assert!(listed(&store).is_empty());
    assert!(
        store
            .reader()
            .unwrap()
            .schedule(schedule.id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        store.reader().unwrap().next_timer_wake_at_ms().unwrap(),
        None
    );
    clock.advance_to(ms("2026-12-29T09:00:00Z"));
    assert!(writer.fire_due_timers().await.unwrap().is_empty());
    assert_eq!(
        store.reader().unwrap().task(task.id).unwrap(),
        Some(task.clone())
    );
    assert!(matches!(
        writer.delete_schedule(schedule.id).await,
        Err(Error::NotFound {
            kind: "schedule",
            ..
        })
    ));
}

#[tokio::test]
async fn a_schedule_needs_a_project_name_text_and_valid_rule() {
    let dir = TempDir::new().unwrap();
    let (store, _clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let writer = store.writer();
    assert!(matches!(
        writer
            .create_schedule(project_id, "  ", "text", weekdays_at_nine())
            .await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        writer
            .create_schedule(project_id, "name", "", weekdays_at_nine())
            .await,
        Err(Error::Invalid(_))
    ));
    let mut bad_zone = weekdays_at_nine();
    bad_zone.timezone = "Nowhere/Special".to_owned();
    assert!(matches!(
        writer
            .create_schedule(project_id, "name", "text", bad_zone)
            .await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        writer
            .create_schedule(ProjectId::new(), "name", "text", weekdays_at_nine())
            .await,
        Err(Error::NotFound {
            kind: "project",
            ..
        })
    ));
    assert!(listed(&store).is_empty());
}

#[tokio::test]
async fn a_removed_project_hides_its_schedules_and_skips_their_runs() {
    let dir = TempDir::new().unwrap();
    let (store, clock) = open(&dir.path().join("crewdeck.db"), MONDAY_0800);
    let project_id = project(&store).await;
    let schedule = create(&store, project_id).await;
    let writer = store.writer();
    writer.remove_project(project_id).await.unwrap();
    assert!(listed(&store).is_empty());
    clock.advance_to(ms("2026-12-21T09:00:00Z"));
    assert!(writer.fire_due_timers().await.unwrap().is_empty());
    let after = store
        .reader()
        .unwrap()
        .schedule(schedule.id)
        .unwrap()
        .unwrap();
    assert_eq!(after.last_run_at_ms, None);
    assert_eq!(after.next_run_at_ms, Some(ms("2026-12-22T09:00:00Z")));
}

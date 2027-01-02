#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;

use crewdeck_store::{
    AttachmentFile, Error, HOOK_FAILURES_BEFORE_PAUSE, HOOK_RUNS_BEFORE_PAUSE, HOOK_RUNS_WINDOW_MS,
    HookError, HookOutcome, NewAgentSession, NewHook, NewHookRun, StartScript, StartText, Store,
};
use crewdeck_types::{
    AgentKind, AgentSessionId, Hook, HookEvent, HookKind, HookRun, KeyLink, ManualClock, Project,
    SessionRole, Task, TaskEventKind, WorkerLocation,
};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    store: Store,
    clock: ManualClock,
    project: Project,
    task: Task,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(1_000);
        let path = dir.path().join("crewdeck.db");
        let store = Store::open_with_clock(path, Arc::new(clock.clone())).unwrap();
        let writer = store.writer();
        let project = writer.create_project("harbor", "/harbor").await.unwrap();
        let task = writer.create_task(project.id, "work", "").await.unwrap();
        Self {
            _dir: dir,
            store,
            clock,
            project,
            task,
        }
    }

    fn new_hook(&self, name: &str, kind: HookKind) -> NewHook {
        let runs = kind.runs_a_program();
        NewHook {
            name: name.to_owned(),
            project_id: Some(self.project.id),
            kind,
            events: if kind == HookKind::BeforeStart {
                Vec::new()
            } else {
                vec![HookEvent::TaskFinished, HookEvent::CardWaiting]
            },
            command: runs.then(|| vec!["/bin/true".to_owned()]),
            key: (!runs).then(|| KeyLink {
                service: "Webhook".to_owned(),
                name: name.to_owned(),
            }),
        }
    }

    async fn hook(&self, kind: HookKind) -> Hook {
        let new = self.new_hook("mine", kind);
        self.store.writer().add_hook(new).await.unwrap()
    }

    fn stored(&self) -> Vec<Hook> {
        self.store.reader().unwrap().hooks(100).unwrap()
    }

    fn runs(&self) -> Vec<HookRun> {
        self.stored().remove(0).runs
    }

    async fn queue(&self, hook: &Hook, count: usize) {
        for _ in 0..count {
            let writer = self.store.writer();
            writer.create_task(self.project.id, "x", "").await.unwrap();
            let reader = self.store.reader().unwrap();
            let Some((_, after)) = reader.hooks_behind().unwrap().pop() else {
                return;
            };
            let seq = reader.last_seq().unwrap();
            let run = NewHookRun {
                task_id: self.task.id,
                event: HookEvent::CardWaiting,
                event_seq: seq,
            };
            writer
                .queue_hook_runs(hook.id, after, seq, vec![run])
                .await
                .unwrap();
        }
    }

    async fn fail_next(&self) {
        let now = self.clock.now_ms();
        let due = self.store.reader().unwrap().due_hook_runs(now).unwrap();
        let writer = self.store.writer();
        writer.start_hook_run(due[0].id).await.unwrap().unwrap();
        let detail = "no".to_owned();
        writer
            .finish_hook_run(due[0].id, HookOutcome::Failed { detail })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_hook_needs_a_free_name_and_events_that_fit_its_kind() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Webhook).await;
    assert_eq!(
        hook.events,
        [HookEvent::CardWaiting, HookEvent::TaskFinished]
    );
    let refused = async |new: NewHook| match fixture.store.writer().add_hook(new).await {
        Err(Error::Hook(error)) => error,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        refused(fixture.new_hook(" mine ", HookKind::Slack)).await,
        HookError::NameTaken("mine".to_owned())
    );
    assert_eq!(
        refused(fixture.new_hook("  ", HookKind::Slack)).await,
        HookError::NameEmpty
    );
    assert_eq!(
        refused(fixture.new_hook(&"x".repeat(41), HookKind::Slack)).await,
        HookError::NameTooLong(41)
    );
    let mut silent = fixture.new_hook("other", HookKind::Script);
    silent.events.clear();
    assert_eq!(refused(silent).await, HookError::NoEvents);
    let mut start = fixture.new_hook("other", HookKind::BeforeStart);
    start.events.push(HookEvent::TaskStarted);
    assert_eq!(refused(start).await, HookError::EventsNotUsed);
}

#[tokio::test]
async fn an_event_is_queued_once_even_when_two_readers_saw_it() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Webhook).await;
    let writer = fixture.store.writer();
    writer
        .create_task(fixture.project.id, "x", "")
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let (_, after) = reader.hooks_behind().unwrap().remove(0);
    let through = reader.last_seq().unwrap();
    for _ in 0..2 {
        let run = NewHookRun {
            task_id: fixture.task.id,
            event: HookEvent::CardWaiting,
            event_seq: through,
        };
        writer
            .queue_hook_runs(hook.id, after, through, vec![run])
            .await
            .unwrap();
    }
    assert_eq!(fixture.runs().len(), 1);
    assert!(reader.hooks_behind().unwrap().is_empty());
}

#[tokio::test]
async fn ten_failures_in_a_row_pause_a_hook_until_it_is_turned_on_again() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Script).await;
    fixture.queue(&hook, HOOK_FAILURES_BEFORE_PAUSE + 1).await;
    for _ in 1..HOOK_FAILURES_BEFORE_PAUSE {
        fixture.fail_next().await;
    }
    assert!(fixture.stored()[0].enabled);
    fixture.fail_next().await;
    let paused = fixture.stored().remove(0);
    assert!(!paused.enabled);
    assert_eq!(
        paused.paused_reason.as_deref(),
        Some("it failed 10 times in a row")
    );
    assert!(paused.runs.iter().all(|run| run.succeeded == Some(false)));

    let writer = fixture.store.writer();
    let on = writer.set_hook_enabled(hook.id, true).await.unwrap();
    assert!(on.enabled && on.paused_reason.is_none());
    assert!(
        fixture
            .store
            .reader()
            .unwrap()
            .hooks_behind()
            .unwrap()
            .is_empty()
    );
    fixture.queue(&hook, 1).await;
    fixture.fail_next().await;
    assert!(fixture.stored()[0].enabled);
}

#[tokio::test]
async fn more_than_thirty_runs_in_ten_minutes_pause_a_hook() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Webhook).await;
    fixture.queue(&hook, HOOK_RUNS_BEFORE_PAUSE).await;
    assert!(fixture.stored()[0].enabled);
    fixture.clock.advance_to(1_000 + HOOK_RUNS_WINDOW_MS);
    fixture.queue(&hook, HOOK_RUNS_BEFORE_PAUSE).await;
    assert!(fixture.stored()[0].enabled);
    fixture.queue(&hook, 1).await;
    let paused = fixture.stored().remove(0);
    assert_eq!(
        paused.paused_reason.as_deref(),
        Some("it ran more than 30 times in 10 minutes")
    );
    assert_eq!(paused.runs.len(), 2 * HOOK_RUNS_BEFORE_PAUSE);
}

#[tokio::test]
async fn ten_failures_stop_what_a_hook_paused_for_too_many_runs_still_has_waiting() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Script).await;
    fixture.queue(&hook, HOOK_RUNS_BEFORE_PAUSE + 1).await;
    let waiting = || {
        let runs = fixture.runs();
        runs.iter().filter(|run| run.succeeded.is_none()).count()
    };
    for left in
        (HOOK_RUNS_BEFORE_PAUSE - HOOK_FAILURES_BEFORE_PAUSE + 1..HOOK_RUNS_BEFORE_PAUSE).rev()
    {
        fixture.fail_next().await;
        assert_eq!(waiting(), left);
    }
    assert_eq!(
        fixture.stored()[0].paused_reason.as_deref(),
        Some("it ran more than 30 times in 10 minutes")
    );
    fixture.fail_next().await;
    assert_eq!(waiting(), 0);
    assert_eq!(
        fixture.stored()[0].paused_reason.as_deref(),
        Some("it failed 10 times in a row")
    );
}

#[tokio::test]
async fn a_run_that_fails_after_the_user_turned_the_hook_off_does_not_count_as_a_pause() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Script).await;
    fixture.queue(&hook, HOOK_FAILURES_BEFORE_PAUSE).await;
    for _ in 1..HOOK_FAILURES_BEFORE_PAUSE {
        fixture.fail_next().await;
    }
    let writer = fixture.store.writer();
    let last = fixture.runs().remove(0).id;
    writer.start_hook_run(last).await.unwrap().unwrap();
    writer.set_hook_enabled(hook.id, false).await.unwrap();
    let detail = "no".to_owned();
    writer
        .finish_hook_run(last, HookOutcome::Failed { detail })
        .await
        .unwrap();
    assert_eq!(fixture.stored()[0].paused_reason, None);
}

#[tokio::test]
async fn turning_a_hook_off_ends_what_was_still_waiting() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::Webhook).await;
    fixture.queue(&hook, 1).await;
    let writer = fixture.store.writer();
    let off = writer.set_hook_enabled(hook.id, false).await.unwrap();
    assert!(!off.enabled && off.paused_reason.is_none());
    let run = fixture.runs().remove(0);
    assert_eq!(run.succeeded, Some(false));
    assert!(run.detail.unwrap().contains("turned off"));
}

#[tokio::test]
async fn after_a_crash_a_message_is_sent_again_and_a_script_is_not() {
    for (kind, again) in [(HookKind::Webhook, true), (HookKind::Script, false)] {
        let fixture = Fixture::new().await;
        let hook = fixture.hook(kind).await;
        fixture.queue(&hook, 1).await;
        let writer = fixture.store.writer();
        let id = fixture.runs()[0].id;
        assert_eq!(writer.start_hook_run(id).await.unwrap(), Some(1));
        writer.recover_hook_runs().await.unwrap();
        let run = fixture.runs().remove(0);
        assert_eq!(run.next_try_at_ms.is_some(), again);
        assert_eq!(run.succeeded, (!again).then_some(false));
        assert_eq!(
            run.detail
                .is_some_and(|detail| detail.contains("never runs a script twice")),
            !again
        );
    }
}

#[tokio::test]
async fn a_before_start_script_runs_once_for_a_task_and_only_while_it_is_on() {
    let fixture = Fixture::new().await;
    let hook = fixture.hook(HookKind::BeforeStart).await;
    let writer = fixture.store.writer();
    let begin = async || {
        writer
            .begin_start_script(hook.id, fixture.task.id)
            .await
            .unwrap()
    };
    assert!(matches!(begin().await, StartScript::Run(_)));
    assert!(matches!(begin().await, StartScript::Skip(reason) if reason.contains("already ran")));
    writer.set_hook_enabled(hook.id, false).await.unwrap();
    assert!(matches!(begin().await, StartScript::Skip(reason) if reason.contains("turned off")));
    let reader = fixture.store.reader().unwrap();
    assert!(reader.start_hooks(fixture.project.id).unwrap().is_empty());
}

#[tokio::test]
async fn a_start_text_that_does_not_fit_is_left_out_and_the_crewmate_still_starts() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let text = |hook: &str| StartText {
        hook: hook.to_owned(),
        text: Ok(AttachmentFile {
            name: format!("{hook}.txt"),
            content: vec![b'x'; 150_000],
        }),
    };
    let session = NewAgentSession {
        id: AgentSessionId::new(),
        task_id: fixture.task.id,
        agent: AgentKind::Devin,
        model: Some("swe-2".to_owned()),
        mode: None,
        acp_session_id: "acp".to_owned(),
        worktree_path: None,
        role: SessionRole::Builder,
        worker_location: WorkerLocation::Local,
    };
    let texts = vec![text("one"), text("two"), text("three")];
    writer
        .record_session_with_action(session, "go".to_owned(), texts, None)
        .await
        .unwrap();
    let reader = fixture.store.reader().unwrap();
    let files = reader.task_attachments(fixture.task.id).unwrap();
    let names = files.iter().map(|file| &file.name).collect::<Vec<_>>();
    assert_eq!(names, ["one.txt", "two.txt"]);
    let events = reader.events(fixture.task.id).unwrap();
    let missing = events.into_iter().find_map(|event| match event.kind {
        TaskEventKind::StartTextMissing { hook, reason } => Some((hook, reason)),
        _ => None,
    });
    let (hook, reason) = missing.unwrap();
    assert_eq!(hook, "three");
    assert!(reason.contains("did not fit"), "{reason}");
}

#[tokio::test]
async fn removing_a_project_deletes_its_hooks() {
    let fixture = Fixture::new().await;
    fixture.hook(HookKind::Webhook).await;
    let writer = fixture.store.writer();
    let mut everywhere = fixture.new_hook("everywhere", HookKind::Webhook);
    everywhere.project_id = None;
    writer.add_hook(everywhere).await.unwrap();
    writer
        .transition_task(fixture.task.id, crewdeck_types::TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(fixture.project.id).await.unwrap();
    let left = fixture.stored();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].name, "everywhere");
}

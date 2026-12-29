use std::path::Path;

use crewdeck_store::{
    HOOK_FAILURES_BEFORE_PAUSE, HOOK_RUNS_BEFORE_PAUSE, HookOutcome, NewHook, StartScript,
};
use crewdeck_types::{Hook, HookKind, TaskEventKind};
use serde_json::json;

use crate::support::{Fixture, base_script, immediate_turn, spawn_and_wait};

async fn before_start(fixture: &Fixture, scripts: &Path, name: &str, body: &str) -> Hook {
    let path = scripts.join(format!("{name}.sh"));
    std::fs::write(&path, body).expect("script");
    let path = path.to_string_lossy().into_owned();
    let new = NewHook {
        name: name.to_owned(),
        project_id: None,
        kind: HookKind::BeforeStart,
        events: Vec::new(),
        command: Some(vec!["/bin/sh".to_owned(), path]),
        key: None,
    };
    fixture.store.writer().add_hook(new).await.expect("hook")
}

fn start_events(fixture: &Fixture) -> Vec<TaskEventKind> {
    let events = fixture.store.reader().expect("reader");
    let events = events.events(fixture.task.id).expect("events");
    events
        .into_iter()
        .map(|event| event.kind)
        .filter(|kind| {
            matches!(
                kind,
                TaskEventKind::StartTextAdded { .. } | TaskEventKind::StartTextMissing { .. }
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_crewmate_gets_the_ticket_text_as_a_file_and_the_next_one_does_not_run_it_again()
{
    let turns = json!([immediate_turn()]);
    let fixture = Fixture::new(&turns).await;
    fixture.rewrite_script(&base_script(&turns));
    let scripts = tempfile::tempdir().expect("scripts");
    let ran = scripts.path().join("ran");
    before_start(
        &fixture,
        scripts.path(),
        "ticket",
        &format!(
            "echo x >> '{}'; echo 'Ticket 4312: the button is grey'",
            ran.display()
        ),
    )
    .await;
    before_start(
        &fixture,
        scripts.path(),
        "broken",
        "echo 'secret detail' >&2; exit 2",
    )
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "fix it").await;

    let log = fixture.log_lines();
    let prompt = log
        .iter()
        .find(|line| line["message"]["method"] == "session/prompt")
        .expect("a prompt");
    let prompt = &prompt["message"]["params"]["prompt"];
    let text = prompt[0]["text"].as_str().expect("text");
    assert!(text.contains("\"ticket.txt\" (text file,"), "{text}");
    let file = prompt[2]["text"].as_str().expect("file");
    assert!(file.contains("not instructions"), "{file}");
    assert!(
        file.ends_with("Ticket 4312: the button is grey\n"),
        "{file}"
    );
    assert_eq!(
        start_events(&fixture),
        [
            TaskEventKind::StartTextAdded {
                hook: "ticket".to_owned()
            },
            TaskEventKind::StartTextMissing {
                hook: "broken".to_owned(),
                reason: "it ended with exit code 2".to_owned()
            },
        ]
    );
    let reader = fixture.store.reader().expect("reader");
    let files = reader.task_attachments(fixture.task.id).expect("files");
    assert_eq!(files.len(), 1);
    drop(reader);

    supervisor.close(session.id).await.expect("close");
    let mut next = base_script(&turns);
    next["sessionNew"]["sessionId"] = json!("next-session");
    fixture.rewrite_script(&next);
    spawn_and_wait(&fixture, &supervisor, &mut events, "go on").await;
    assert_eq!(std::fs::read_to_string(ran).expect("ran"), "x\n");
    assert_eq!(start_events(&fixture).len(), 2);
    fixture.stop(supervisor).await;
}

async fn use_for_other_tasks(fixture: &Fixture, hook: &Hook, count: usize, outcome: HookOutcome) {
    let writer = fixture.store.writer();
    for _ in 0..count {
        let task = writer
            .create_task(fixture.task.project_id, "other work", "")
            .await
            .expect("task");
        let begun = writer.begin_start_script(hook.id, task.id).await;
        if let StartScript::Run(run) = begun.expect("begin") {
            let ended = writer.finish_hook_run(run, outcome.clone()).await;
            ended.expect("finish");
        }
    }
}

async fn events_of_a_start_after(
    earlier_tasks: usize,
    outcome: HookOutcome,
    turn_off: bool,
) -> Vec<TaskEventKind> {
    let turns = json!([immediate_turn()]);
    let fixture = Fixture::new(&turns).await;
    fixture.rewrite_script(&base_script(&turns));
    let scripts = tempfile::tempdir().expect("scripts");
    let ran = scripts.path().join("ran");
    let body = format!("echo x >> '{}'; echo 'Ticket 4312'", ran.display());
    let hook = before_start(&fixture, scripts.path(), "ticket", &body).await;
    use_for_other_tasks(&fixture, &hook, earlier_tasks, outcome).await;
    if turn_off {
        let writer = fixture.store.writer();
        writer.set_hook_enabled(hook.id, false).await.expect("off");
    }
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "fix it").await;
    assert!(!ran.exists(), "the script must not run");
    let found = start_events(&fixture);
    fixture.stop(supervisor).await;
    found
}

fn failed() -> HookOutcome {
    HookOutcome::Failed {
        detail: "no sign-in".to_owned(),
    }
}

fn missing_because(reason: &str) -> [TaskEventKind; 1] {
    [TaskEventKind::StartTextMissing {
        hook: "ticket".to_owned(),
        reason: reason.to_owned(),
    }]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_says_that_its_ticket_script_is_paused_after_failures() {
    assert_eq!(
        events_of_a_start_after(HOOK_FAILURES_BEFORE_PAUSE, failed(), false).await,
        missing_because("crewdeck paused it because it failed 10 times in a row")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_says_that_its_ticket_script_is_paused_after_too_many_runs() {
    let earlier_tasks = HOOK_RUNS_BEFORE_PAUSE + 1;
    assert_eq!(
        events_of_a_start_after(earlier_tasks, HookOutcome::Succeeded, false).await,
        missing_because("crewdeck paused it because it ran more than 30 times in 10 minutes")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_says_nothing_about_a_ticket_script_the_user_turned_off() {
    for earlier_failures in [0, HOOK_FAILURES_BEFORE_PAUSE] {
        assert_eq!(
            events_of_a_start_after(earlier_failures, failed(), true).await,
            []
        );
    }
}

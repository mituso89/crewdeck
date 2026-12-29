use std::path::Path;

use crewdeck_store::NewHook;
use crewdeck_types::{HookKind, TaskEventKind};
use serde_json::json;

use crate::support::{Fixture, base_script, immediate_turn, spawn_and_wait};

async fn before_start(fixture: &Fixture, scripts: &Path, name: &str, body: &str) {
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
    fixture.store.writer().add_hook(new).await.expect("hook");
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

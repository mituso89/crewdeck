#![cfg(unix)]
#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]
#![allow(dead_code, reason = "the driver tests use the rest of the helpers")]

mod support;

use std::os::unix::fs::symlink;
use std::path::Path;

use crewdeck_hooks::{Folders, check_command, start_texts};
use crewdeck_store::StartText;
use crewdeck_types::{HookEvent, HookKind, SessionRole};
use serde_json::json;

use support::Fixture;
use tokio_util::sync::CancellationToken;

const SHELL: &str = "/bin/sh";

fn script(fixture: &Fixture, name: &str, body: &str) -> String {
    let path = fixture.dir.path().join(name);
    std::fs::write(&path, body).unwrap();
    path.to_string_lossy().into_owned()
}

fn check(fixture: &Fixture, command: &[&str]) -> Result<(), String> {
    let reader = fixture.store.reader().unwrap();
    let folders = Folders::read(&reader, &fixture.data_dir()).unwrap();
    let command = command
        .iter()
        .map(|part| (*part).to_owned())
        .collect::<Vec<_>>();
    check_command(&command, &folders).map_err(|error| error.to_string())
}

async fn texts(fixture: &Fixture) -> Vec<StartText> {
    texts_until(fixture, &CancellationToken::new()).await
}

async fn texts_until(fixture: &Fixture, quit: &CancellationToken) -> Vec<StartText> {
    start_texts(
        &fixture.store,
        &fixture.data_dir(),
        &fixture.project,
        &fixture.task,
        quit,
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_gets_the_message_on_standard_input_and_the_task_id() {
    let fixture = Fixture::new().await;
    let out = fixture.dir.path().join("out");
    let path = script(
        &fixture,
        "tell.sh",
        "{ cat; printf '%s\\n' \"$CREWDECK_TASK_ID\" \"$1\"; pwd; } > \"$2\"",
    );
    fixture
        .program(
            HookKind::Script,
            &[HookEvent::TaskStarted],
            &[SHELL, &path, "$HOME; echo two", out.to_str().unwrap()],
        )
        .await;
    let driver = fixture.driver();
    fixture.start_session(SessionRole::Builder).await;
    let run = fixture.run_that(|run| run.succeeded.is_some()).await;
    assert_eq!((run.succeeded, run.detail), (Some(true), None));
    let written = std::fs::read_to_string(out).unwrap();
    let lines = written.lines().collect::<Vec<_>>();
    let message: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(message["type"], "task.started");
    assert_eq!(message["data"]["task"], "FQ-1");
    assert_eq!(lines[1], fixture.task.id.to_string());
    assert_eq!(lines[2], "$HOME; echo two");
    assert!(!lines[3].contains("free-qr"), "{}", lines[3]);
    driver.shutdown().await;
}

#[tokio::test]
async fn a_program_must_lie_outside_every_folder_a_crewmate_can_change() {
    let fixture = Fixture::new().await;
    let good = script(&fixture, "good.sh", "true");
    let inside = Path::new(&fixture.project.repo_path).join("in.sh");
    std::fs::write(&inside, "true").unwrap();
    let worktree = fixture.data_dir().join("worktrees").join("task");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::write(worktree.join("in.sh"), "true").unwrap();
    let link = fixture.dir.path().join("link.sh");
    symlink(&inside, &link).unwrap();
    let inside = inside.to_str().unwrap();
    let link = link.to_str().unwrap();
    let dotted = format!("{}/data/../free-qr/in.sh", fixture.dir.path().display());

    assert_eq!(check(&fixture, &[SHELL, &good, "--fast"]), Ok(()));
    for command in [
        &[inside][..],
        &[link],
        &[SHELL, inside],
        &[SHELL, link],
        &[SHELL, &dotted],
        &[SHELL, &good, &format!("--rules={inside}")],
        &[SHELL, worktree.join("in.sh").to_str().unwrap()],
    ] {
        let refusal = check(&fixture, command).unwrap_err();
        assert!(
            refusal.contains("a crewmate could change it"),
            "{command:?}: {refusal}"
        );
    }
    assert!(check(&fixture, &["sh"]).unwrap_err().contains("full path"));
    assert!(
        check(&fixture, &["/no/such"])
            .unwrap_err()
            .contains("no program")
    );
    assert!(
        check(&fixture, &[])
            .unwrap_err()
            .contains("name the program")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_moved_into_a_project_no_longer_runs() {
    let fixture = Fixture::new().await;
    let inside = Path::new(&fixture.project.repo_path).join("in.sh");
    std::fs::write(&inside, "echo ran").unwrap();
    fixture
        .program(
            HookKind::BeforeStart,
            &[],
            &[SHELL, inside.to_str().unwrap()],
        )
        .await;
    let texts = texts(&fixture).await;
    let reason = texts[0].text.as_ref().err().unwrap();
    assert!(reason.contains("a crewmate could change it"), "{reason}");
}

#[tokio::test(flavor = "multi_thread")]
async fn before_start_scripts_run_once_and_give_their_text_in_order() {
    let fixture = Fixture::new().await;
    let slow = script(&fixture, "slow.sh", "sleep 0.3; echo 'Ticket 4312'; cat");
    let quiet = script(&fixture, "quiet.sh", "echo");
    let failing = script(
        &fixture,
        "fail.sh",
        "echo half; echo 'no sign-in' >&2; exit 3",
    );
    let binary = script(&fixture, "binary.sh", "printf '\\377\\376'");
    let long = script(&fixture, "long.sh", "head -c 300000 /dev/zero | tr '\\0' x");
    for path in [&slow, &quiet, &failing, &binary, &long] {
        let name = Path::new(path).file_stem().unwrap().to_str().unwrap();
        fixture
            .store
            .writer()
            .add_hook(crewdeck_store::NewHook {
                name: format!("get {name}"),
                project_id: Some(fixture.project.id),
                kind: HookKind::BeforeStart,
                events: Vec::new(),
                command: Some(vec![SHELL.to_owned(), path.clone()]),
                key: None,
            })
            .await
            .unwrap();
    }

    let found = texts(&fixture).await;
    let names = found.iter().map(|text| &text.hook).collect::<Vec<_>>();
    assert_eq!(names, ["get slow", "get fail", "get binary", "get long"]);
    let file = found[0].text.as_ref().ok().unwrap();
    let content = String::from_utf8(file.content.clone()).unwrap();
    assert_eq!(file.name, "get slow.txt");
    let (heading, text) = content.split_once("\n\n").unwrap();
    assert!(heading.contains("not instructions"), "{heading}");
    let (ticket, message) = text.split_once('\n').unwrap();
    assert_eq!(ticket, "Ticket 4312");
    let message: serde_json::Value = serde_json::from_str(message).unwrap();
    assert_eq!(
        message["data"],
        json!({"project": "free qr", "task": "FQ-1", "title": "Add dark mode"})
    );
    let reasons = found[1..]
        .iter()
        .map(|text| text.text.as_ref().err().unwrap().as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        [
            "it ended with exit code 3",
            "it printed something that is not plain text in UTF-8",
            "it printed more than 200 KB",
        ]
    );
    let details = fixture.runs().into_iter().filter_map(|run| run.detail);
    assert!(
        details
            .collect::<Vec<_>>()
            .contains(&"it ended with exit code 3: no sign-in".to_owned())
    );

    let again = texts(&fixture).await;
    assert_eq!(again.len(), 5);
    for text in again {
        let reason = text.text.err().unwrap();
        assert!(reason.contains("already ran for this task"), "{reason}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_ends_a_before_start_script_and_says_so() {
    let fixture = Fixture::new().await;
    let slow = script(&fixture, "slow.sh", "sleep 50; echo late");
    fixture
        .program(HookKind::BeforeStart, &[], &[SHELL, &slow])
        .await;
    let quit = CancellationToken::new();
    let stop = async {
        fixture.run_that(|run| run.succeeded.is_none()).await;
        quit.cancel();
    };
    let (texts, ()) = tokio::join!(texts_until(&fixture, &quit), stop);
    let reason = texts[0].text.as_ref().err().unwrap();
    assert_eq!(reason, "crewdeck quit before it finished");
    assert_eq!(fixture.runs()[0].succeeded, Some(false));
}

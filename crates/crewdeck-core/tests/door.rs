#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{CONTROL_FILE, Control, Core, Door, DoorKeeper, Host};
use crewdeck_types::{
    AGENT_SESSION_VAR, CommandError, CoreAnswer, CoreCommand, CoreReply, CoreRequest, DeviceId,
    NotificationProblem,
};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use reqwest::{Response, StatusCode};

#[path = "support/core.rs"]
mod core;

use core::{direction, numbered, open_core};

struct QuietHost;

impl Host for QuietHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

const PATIENCE: Duration = Duration::from_secs(20);
const DOOR_FOLDER_VAR: &str = "CREWDECK_TEST_DOOR_FOLDER";

fn control(data_dir: &Path) -> Control {
    let bytes = std::fs::read(data_dir.join(CONTROL_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn send(control: &Control, token: &str, request: &CoreRequest) -> Response {
    reqwest::Client::new()
        .post(format!("{}/request", control.url))
        .bearer_auth(token)
        .json(request)
        .send()
        .await
        .unwrap()
}

async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let error: CommandError = response.json().await.unwrap();
    (status, error.message)
}

async fn open_door(core: &Arc<Core>, device_id: DeviceId) -> Door {
    Door::open(Arc::clone(core), device_id).await.unwrap()
}

#[tokio::test]
async fn the_door_answers_its_own_computer_and_only_with_the_right_token() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    assert_eq!(control.device_id, here);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = std::fs::metadata(dir.path().join(CONTROL_FILE)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
    let request = numbered(here, direction("use spaces"));
    let (status, message) = refusal(send(&control, "wrong", &request).await).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(message, "unauthorized");
    assert!(
        core.store
            .reader()
            .unwrap()
            .directions()
            .unwrap()
            .is_empty()
    );

    let reply: CoreReply = send(&control, &control.token, &request)
        .await
        .json()
        .await
        .unwrap();
    assert!(matches!(
        reply,
        CoreReply::Done { answer: CoreAnswer::Directions(list) } if list.len() == 1
    ));
    door.close().await;
    assert!(!dir.path().join(CONTROL_FILE).exists());
    core.store.close().await;
}

#[tokio::test]
async fn another_computer_is_refused_until_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let request = numbered(DeviceId::new(), CoreCommand::Snapshot);
    let (status, message) = refusal(send(&control, &control.token, &request).await).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        message,
        "this computer does not let other computers in; on that computer, turn on Let my other computers in under Settings > Computers, or run crewdeck-cli let-computers-in on"
    );
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let answered = send(&control, &control.token, &request).await;
    assert_eq!(answered.status(), StatusCode::OK);
    core.store
        .writer()
        .set_let_computers_in(false)
        .await
        .unwrap();
    let refused = send(&control, &control.token, &request).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn a_request_that_cannot_be_read_is_refused_with_words() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let response = reqwest::Client::new()
        .post(format!("{}/request", control.url))
        .bearer_auth(&control.token)
        .json(&serde_json::json!({"command": {"kind": "doSomethingElse"}}))
        .send()
        .await
        .unwrap();
    let (status, message) = refusal(response).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!message.is_empty());
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn answers_are_compressed_for_a_caller_that_can_read_that() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    let response = reqwest::Client::builder()
        .no_gzip()
        .build()
        .unwrap()
        .post(format!("{}/request", control.url))
        .bearer_auth(&control.token)
        .header(ACCEPT_ENCODING, "gzip")
        .json(&numbered(here, CoreCommand::Settings))
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()[CONTENT_ENCODING], "gzip");
    assert!(response.bytes().await.unwrap().starts_with(&[0x1f, 0x8b]));
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn the_app_door_follows_the_switch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(CONTROL_FILE);
    std::fs::write(&file, "left by a crash").unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let keeper = DoorKeeper::start(Arc::clone(&core), DeviceId::new());
    let is_open = async |open: bool| {
        tokio::time::timeout(PATIENCE, async {
            while file.exists() != open {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    };
    is_open(false).await;
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    is_open(true).await;
    let opened = control(dir.path());
    core.store.writer().set_stay_awake(false).await.unwrap();
    core.store
        .writer()
        .set_let_computers_in(false)
        .await
        .unwrap();
    is_open(false).await;
    let ping = reqwest::get(format!("{}/ping", opened.url)).await;
    assert!(ping.is_err());
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    is_open(true).await;
    assert_ne!(control(dir.path()).token, opened.token);
    keeper.stop().await;
    assert!(!file.exists());
    core.store.close().await;
}

#[tokio::test]
#[ignore = "started by the test below, as a program of its own"]
async fn a_program_asks_the_door() {
    let folder = std::env::var(DOOR_FOLDER_VAR).unwrap();
    let control = control(Path::new(&folder));
    let request = numbered(control.device_id, CoreCommand::Settings);
    let response = send(&control, &control.token, &request).await;
    println!("status {}", response.status().as_u16());
    println!("{}", response.text().await.unwrap());
}

fn ask_from_a_program(folder: &Path, marked: bool) -> String {
    let mut program = Command::new(std::env::current_exe().unwrap());
    program
        .args([
            "--ignored",
            "--exact",
            "--nocapture",
            "a_program_asks_the_door",
        ])
        .env(DOOR_FOLDER_VAR, folder)
        .env_remove(AGENT_SESSION_VAR);
    if marked {
        program.env(AGENT_SESSION_VAR, "crew");
    }
    let output = program.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_that_an_agent_started_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    for (marked, status) in [(false, "status 200"), (true, "status 403")] {
        let folder = dir.path().to_path_buf();
        let shown = tokio::task::spawn_blocking(move || ask_from_a_program(&folder, marked))
            .await
            .unwrap();
        assert!(shown.contains(status), "{shown}");
        assert_eq!(shown.contains("cannot control crewdeck"), marked);
    }
    door.close().await;
    core.store.close().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removing_the_marker_from_a_child_does_not_open_the_door() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let folder = dir.path().to_path_buf();
    let shown = tokio::task::spawn_blocking(move || {
        let output = Command::new("sh")
            .args([
                "-c",
                "env -u \"$0\" \"$1\" --ignored --exact --nocapture a_program_asks_the_door; true",
                AGENT_SESSION_VAR,
            ])
            .arg(std::env::current_exe().unwrap())
            .env(AGENT_SESSION_VAR, "crew")
            .env(DOOR_FOLDER_VAR, folder)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    })
    .await
    .unwrap();
    assert!(shown.contains("status 403"), "{shown}");
    door.close().await;
    core.store.close().await;
}

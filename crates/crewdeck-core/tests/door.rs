#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewdeck_core::{
    CONTROL_FILE, Control, Core, Door, DoorKeeper, Host, LinkAsk, LinkRefusal, LinkResult,
};
use crewdeck_types::{
    AGENT_SESSION_VAR, CommandError, CoreAnswer, CoreCommand, CoreReply, CoreRequest, DeviceId,
    NotificationProblem, UpdateStep, UpdateView,
};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use reqwest::{Response, StatusCode};
use serde::Serialize;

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

struct HostWithUpdater(AtomicBool);

impl Host for HostWithUpdater {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}

    fn update(&self, start: bool) -> Option<UpdateView> {
        self.0.fetch_or(start, Ordering::SeqCst);
        Some(UpdateView {
            version: "0.7.0".to_owned(),
            block: None,
            step: UpdateStep::Checking,
        })
    }
}

const PATIENCE: Duration = Duration::from_secs(20);
const DOOR_FOLDER_VAR: &str = "CREWDECK_TEST_DOOR_FOLDER";

fn control(data_dir: &Path) -> Control {
    let bytes = std::fs::read(data_dir.join(CONTROL_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn send(control: &Control, token: &str, request: &CoreRequest) -> Response {
    post(control, "/request", token, request).await
}

async fn post(control: &Control, path: &str, token: &str, body: &impl Serialize) -> Response {
    reqwest::Client::new()
        .post(format!("{}{path}", control.url))
        .bearer_auth(token)
        .json(body)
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
async fn a_connected_computer_gets_answers_only_while_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let wrong = post(&control, "/link", "wrong", &LinkAsk::About).await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    for let_in in [false, true, false] {
        core.store
            .writer()
            .set_let_computers_in(let_in)
            .await
            .unwrap();
        let snapshot = Box::new(numbered(DeviceId::new(), CoreCommand::Snapshot));
        for ask in [
            LinkAsk::About,
            LinkAsk::Changed { after: None },
            LinkAsk::Request { request: snapshot },
            LinkAsk::Update { start: false },
        ] {
            let answer: LinkResult = post(&control, "/link", &control.token, &ask)
                .await
                .json()
                .await
                .unwrap();
            match answer {
                LinkResult::Refused { reason, message } => {
                    assert!(!let_in);
                    assert_eq!(reason, LinkRefusal::TurnedOff);
                    assert!(
                        message.contains("does not let other computers in"),
                        "{message}"
                    );
                }
                LinkResult::About { .. } => assert!(let_in && ask == LinkAsk::About),
                LinkResult::Changed { .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Changed { .. }));
                }
                LinkResult::Reply { .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Request { .. }));
                }
                LinkResult::Update { app, .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Update { .. }));
                    assert_eq!(app, None);
                }
                LinkResult::NotDone { error } => panic!("{error:?}"),
            }
        }
    }
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn a_policy_keeps_other_computers_out_also_while_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let theirs = numbered(DeviceId::new(), CoreCommand::Snapshot);
    for (policy, allowed) in [
        (r#"{ "remoteAccess": false }"#, false),
        ("not a policy", false),
        (r#"{ "remoteAccess": true }"#, true),
    ] {
        std::fs::write(dir.path().join("policy.json"), policy).unwrap();
        let response = send(&control, &control.token, &theirs).await;
        assert_eq!(response.status() == StatusCode::OK, allowed, "{policy}");
        if !allowed {
            let (status, message) = refusal(response).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(message.contains("turned off on this computer"), "{message}");
        }
        for ask in [
            LinkAsk::About,
            LinkAsk::Changed { after: None },
            LinkAsk::Request {
                request: Box::new(theirs.clone()),
            },
            LinkAsk::Update { start: true },
        ] {
            let answer: LinkResult = post(&control, "/link", &control.token, &ask)
                .await
                .json()
                .await
                .unwrap();
            let refused = matches!(
                answer,
                LinkResult::Refused {
                    reason: LinkRefusal::OffByPolicy,
                    ..
                }
            );
            assert_eq!(refused, !allowed, "{policy}");
        }
        let own = numbered(here, CoreCommand::Snapshot);
        let answered = send(&control, &control.token, &own).await;
        assert_eq!(answered.status(), StatusCode::OK);
    }
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn only_a_connected_computer_that_is_let_in_starts_the_update_of_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(HostWithUpdater(AtomicBool::new(false)));
    let core = open_core(dir.path(), Arc::clone(&host) as Arc<dyn Host>);
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    for (let_in, start, started) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        core.store
            .writer()
            .set_let_computers_in(let_in)
            .await
            .unwrap();
        let ask = LinkAsk::Update { start };
        let answer: LinkResult = post(&control, "/link", &control.token, &ask)
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(
            matches!(answer, LinkResult::Update { app: Some(_), .. }),
            let_in
        );
        assert_eq!(host.0.load(Ordering::SeqCst), started);
    }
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
async fn the_app_door_follows_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(CONTROL_FILE);
    let policy = dir.path().join("policy.json");
    std::fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let keeper = DoorKeeper::start(Arc::clone(&core), DeviceId::new());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!file.exists());
    let is_open = async |open: bool| {
        tokio::time::timeout(PATIENCE, async {
            while file.exists() != open {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    };
    std::fs::remove_file(&policy).unwrap();
    is_open(true).await;
    std::fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    is_open(false).await;
    keeper.stop().await;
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
    let link = post(&control, "/link", &control.token, &LinkAsk::About).await;
    println!("link {}", link.status().as_u16());
}

fn program(name: &str, folder: &Path, marked: bool) -> Command {
    let mut program = Command::new(std::env::current_exe().unwrap());
    program
        .args(["--ignored", "--exact", "--nocapture", name])
        .env(DOOR_FOLDER_VAR, folder)
        .env_remove(AGENT_SESSION_VAR);
    if marked {
        program.env(AGENT_SESSION_VAR, "crew");
    }
    program
}

fn shown_by(mut program: Command) -> String {
    let output = program.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_that_an_agent_started_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    for (marked, status, link) in [
        (false, "status 200", "link 200"),
        (true, "status 403", "link 403"),
    ] {
        let folder = dir.path().to_path_buf();
        let shown = tokio::task::spawn_blocking(move || {
            shown_by(program("a_program_asks_the_door", &folder, marked))
        })
        .await
        .unwrap();
        assert!(shown.contains(status) && shown.contains(link), "{shown}");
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

#[cfg(target_os = "linux")]
mod shared_addresses {
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};

    use tokio::net::{TcpListener, TcpSocket};

    use super::*;

    const PORTS_VAR: &str = "CREWDECK_TEST_DOOR_PORTS";
    const PORTS: usize = 8;

    async fn connect_from(port: u16, to: SocketAddr) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind((Ipv4Addr::LOCALHOST, port).into()).unwrap();
        let stream = socket.connect(to).await.unwrap().into_std().unwrap();
        stream.set_nonblocking(false).unwrap();
        stream
    }

    #[tokio::test]
    #[ignore = "started by the test below, as a program of its own"]
    async fn a_program_asks_the_door_from_shared_addresses() {
        let folder = std::env::var(DOOR_FOLDER_VAR).unwrap();
        let ports: Vec<u16> = serde_json::from_str(&std::env::var(PORTS_VAR).unwrap()).unwrap();
        let control = control(Path::new(&folder));
        let door = control
            .url
            .strip_prefix("http://")
            .unwrap()
            .parse()
            .unwrap();
        for port in ports {
            let request = numbered(control.device_id, CoreCommand::Settings);
            let body = serde_json::to_string(&request).unwrap();
            let mut stream = connect_from(port, door).await;
            write!(
                stream,
                "POST /request HTTP/1.1\r\nHost: {door}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                control.token,
                body.len()
            )
            .unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            println!("{answer}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_is_refused_when_another_program_uses_the_same_local_address() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_core(dir.path(), Arc::new(QuietHost));
        let door = open_door(&core, DeviceId::new()).await;
        let other_server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut others = Vec::new();
        for _ in 0..PORTS {
            others.push(connect_from(0, other_server.local_addr().unwrap()).await);
        }
        let ports: Vec<u16> = others
            .iter()
            .map(|other| other.local_addr().unwrap().port())
            .collect();
        let mut agent = program(
            "shared_addresses::a_program_asks_the_door_from_shared_addresses",
            dir.path(),
            true,
        );
        agent.env(PORTS_VAR, serde_json::to_string(&ports).unwrap());
        let shown = tokio::task::spawn_blocking(move || shown_by(agent))
            .await
            .unwrap();
        assert_eq!(shown.matches("HTTP/1.1 403").count(), PORTS, "{shown}");
        drop(others);
        door.close().await;
        core.store.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_is_refused_when_it_connects_through_an_ipv6_socket() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_core(dir.path(), Arc::new(QuietHost));
        let door = open_door(&core, DeviceId::new()).await;
        let mut mapped = control(dir.path());
        mapped.url = mapped.url.replace("127.0.0.1", "[::ffff:127.0.0.1]");
        let folder = tempfile::tempdir().unwrap();
        let file = serde_json::to_vec(&mapped).unwrap();
        std::fs::write(folder.path().join(CONTROL_FILE), file).unwrap();
        let agent = program("a_program_asks_the_door", folder.path(), true);
        let shown = tokio::task::spawn_blocking(move || shown_by(agent))
            .await
            .unwrap();
        assert!(shown.contains("status 403"), "{shown}");
        door.close().await;
        core.store.close().await;
    }
}

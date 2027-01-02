#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crewdeck_core::LinkAsk;
use crewdeck_types::{AGENT_SESSION_VAR, CoreCommand, DeviceId};

#[path = "support/core.rs"]
mod core;
#[path = "support/door.rs"]
mod door;
#[path = "support/requests.rs"]
mod numbered_requests;

use core::open_core;
use door::{QuietHost, control, open_door, post, send};
use numbered_requests::numbered;

const DOOR_FOLDER_VAR: &str = "CREWDECK_TEST_DOOR_FOLDER";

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
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    use std::process::Stdio;

    use crewdeck_core::CONTROL_FILE;
    use tokio::net::{TcpListener, TcpSocket};

    use super::*;

    const PORTS_VAR: &str = "CREWDECK_TEST_DOOR_PORTS";
    const OTHER_SERVER_VAR: &str = "CREWDECK_TEST_OTHER_SERVER";
    const HOLDS: &str = "holds ";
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

    #[tokio::test]
    #[ignore = "started by the test below, as a program of its own"]
    async fn a_program_holds_connections_to_another_server() {
        let other_server = std::env::var(OTHER_SERVER_VAR).unwrap().parse().unwrap();
        let mut held = Vec::new();
        for _ in 0..PORTS {
            held.push(connect_from(0, other_server).await);
        }
        let ports: Vec<u16> = held
            .iter()
            .map(|held| held.local_addr().unwrap().port())
            .collect();
        println!("{HOLDS}{}", serde_json::to_string(&ports).unwrap());
        std::io::stdin().read_line(&mut String::new()).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_user_is_let_in_when_an_agent_uses_the_same_local_address_for_another_server() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_core(dir.path(), Arc::new(QuietHost));
        let door = open_door(&core, DeviceId::new()).await;
        let other_server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let mut agent = program(
            "shared_addresses::a_program_holds_connections_to_another_server",
            dir.path(),
            true,
        );
        let mut agent = agent
            .env(
                OTHER_SERVER_VAR,
                other_server.local_addr().unwrap().to_string(),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(agent.stdout.take().unwrap())
            .lines()
            .map(Result::unwrap);
        let ports = said
            .find_map(|line| Some(line.split_once(HOLDS)?.1.to_owned()))
            .unwrap();
        for (marked, answer) in [(false, "HTTP/1.1 200"), (true, "HTTP/1.1 403")] {
            let mut caller = program(
                "shared_addresses::a_program_asks_the_door_from_shared_addresses",
                dir.path(),
                marked,
            );
            caller.env(PORTS_VAR, &ports);
            let shown = tokio::task::spawn_blocking(move || shown_by(caller))
                .await
                .unwrap();
            assert_eq!(shown.matches(answer).count(), PORTS, "{shown}");
        }
        drop(agent.stdin.take());
        said.for_each(drop);
        assert!(agent.wait().unwrap().success());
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

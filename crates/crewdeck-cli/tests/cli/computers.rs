#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewdeck_core::{Computers, SshSetup};
use crewdeck_store::Store;
use crewdeck_types::{
    AboutComputer, AddComputer, AddedComputer, AgentKind, ComputerConnection, ComputerProblem,
};
use serde_json::json;
use tempfile::TempDir;

use crate::support::{CoreRun, immediate_turn, start_core};

const WAIT: Duration = Duration::from_secs(30);

struct FarSide {
    dir: TempDir,
    port: u16,
    server: Child,
}

impl Drop for FarSide {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

impl FarSide {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name).display().to_string();
        for key in ["host", "other-host", "id"] {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f", &at(key)])
                .status()
                .unwrap();
            assert!(made.success());
        }
        fs::copy(at("id.pub"), at("authorized_keys")).unwrap();
        fs::create_dir_all(at("home")).unwrap();
        let cli = PathBuf::from(at("bin/crewdeck-cli"));
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(
            &cli,
            format!(
                "#!/bin/sh\nenv > '{}'\necho $$ >> '{}'\nexec '{}' \"$@\"\n",
                at("env"),
                at("pids"),
                env!("CARGO_BIN_EXE_crewdeck-cli")
            ),
        )
        .unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fs::write(
            at("sshd.conf"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nPidFile none\nSetEnv PATH={}:/usr/bin:/bin HOME={} XDG_DATA_HOME={}\n",
                at("host"),
                at("authorized_keys"),
                at("bin"),
                at("home"),
                at("data"),
            ),
        )
        .unwrap();
        let server = Command::new("/usr/sbin/sshd")
            .args(["-D", "-f", &at("sshd.conf"), "-E", &at("sshd.log")])
            .stdin(Stdio::null())
            .spawn()
            .expect("these tests need the OpenSSH server at /usr/sbin/sshd");
        let deadline = Instant::now() + WAIT;
        while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
            assert!(Instant::now() < deadline, "sshd did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let side = Self { dir, port, server };
        let common = format!(
            "  HostName 127.0.0.1\n  Port {port}\n  IdentityFile {}\n  IdentitiesOnly yes\n  UserKnownHostsFile {}\n  StrictHostKeyChecking accept-new\n  ForwardAgent yes\n",
            side.path("id").display(),
            side.path("known").display(),
        );
        fs::create_dir_all(side.path("ssh")).unwrap();
        fs::write(
            side.path("ssh/config"),
            format!("Host box\n{common}Host far\n{common}  ProxyJump box\n"),
        )
        .unwrap();
        side.knows("host.pub");
        side
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn knows(&self, key: &str) {
        let key = fs::read_to_string(self.path(key)).unwrap();
        let line = format!("[127.0.0.1]:{} {key}", self.port);
        fs::write(self.path("known"), line).unwrap();
    }

    fn data_dir(&self) -> PathBuf {
        self.path("data").join(crewdeck_core::APP_IDENTIFIER)
    }

    fn start_crewdeck(&self) -> CoreRun {
        let turns = json!([immediate_turn()]);
        fs::create_dir_all(self.path("core")).unwrap();
        start_core(&self.path("core"), &self.data_dir(), &turns, &turns)
    }

    fn pids(&self) -> Vec<String> {
        let pids = fs::read_to_string(self.path("pids")).unwrap_or_default();
        pids.lines().map(str::to_owned).collect()
    }

    fn computers(&self) -> Computers {
        let here = self.path("here");
        fs::create_dir_all(&here).unwrap();
        let store = Arc::new(Store::open(here.join("crewdeck.db")).unwrap());
        let setup = SshSetup {
            program: "ssh".into(),
            user_config: Some(self.path("ssh/config")),
            system_config: None,
            folder: here.join("computers"),
        };
        Computers::new(store, setup)
    }
}

fn is_running(pid: &str) -> bool {
    Path::new("/proc").join(pid).exists()
}

async fn add(computers: &Computers, address: &str) -> AddedComputer {
    let input = AddComputer {
        address: address.to_owned(),
    };
    computers.add(&input).await.unwrap()
}

async fn problem(computers: &Computers, address: &str) -> ComputerProblem {
    match add(computers, address).await {
        AddedComputer::NotAdded { problem } => problem,
        AddedComputer::Added { computers } => panic!("added {computers:?}"),
    }
}

async fn about(computers: &Computers) -> AboutComputer {
    let connected = until(computers, |connection| {
        matches!(connection, ComputerConnection::Connected { .. })
    });
    match connected.await {
        ComputerConnection::Connected { about, public_host } => {
            assert_eq!(public_host, None);
            about
        }
        other => panic!("{other:?}"),
    }
}

async fn until(
    computers: &Computers,
    what: impl Fn(&ComputerConnection) -> bool,
) -> ComputerConnection {
    let mut changes = computers.subscribe();
    let seen = async {
        loop {
            let connection = computers.list().remove(0).connection;
            if what(&connection) {
                return connection;
            }
            changes.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, seen).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_behind_a_jump_host_is_added_over_one_connection_that_stays_open() {
    let side = FarSide::start();
    let _core = side.start_crewdeck();
    let computers = side.computers();
    assert_eq!(computers.suggestions().await.unwrap(), ["box", "far"]);

    let AddedComputer::Added { .. } = add(&computers, "far").await else {
        panic!("not added");
    };
    let about = about(&computers).await;
    assert_eq!(about.version, env!("CARGO_PKG_VERSION"));
    assert!(about.free_disk_bytes.is_some_and(|free| free > 0));
    let agents = about.agents.iter().map(|agent| agent.agent);
    assert_eq!(agents.collect::<Vec<_>>(), AgentKind::ALL);
    assert_eq!(computers.suggestions().await.unwrap(), ["box"]);

    let env = fs::read_to_string(side.path("env")).unwrap();
    assert!(!env.contains("SSH_AUTH_SOCK="), "{env}");

    let id = computers.list()[0].id;
    computers.check_again(id).unwrap();
    until(&computers, |connection| {
        matches!(connection, ComputerConnection::Connected { .. })
    })
    .await;
    let pids = side.pids();
    assert_eq!(pids.len(), 1, "{pids:?}");
    assert!(is_running(&pids[0]));

    assert!(computers.remove(id).await.unwrap().is_empty());
    let deadline = Instant::now() + WAIT;
    while is_running(&pids[0]) {
        assert!(Instant::now() < deadline, "the connection stayed open");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_kept_and_connects_again_after_a_restart() {
    let side = FarSide::start();
    let _core = side.start_crewdeck();
    let computers = side.computers();
    add(&computers, "box").await;
    let id = computers.list()[0].id;
    computers.stop().await;

    let computers = side.computers();
    computers.start().await.unwrap();
    let kept = &computers.list()[0];
    assert_eq!((kept.id, kept.address.as_str()), (id, "box"));
    about(&computers).await;
    computers.remove(id).await.unwrap();

    let computers = side.computers();
    computers.start().await.unwrap();
    assert!(computers.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_opens_again_by_itself() {
    let side = FarSide::start();
    let _core = side.start_crewdeck();
    let computers = side.computers();
    add(&computers, "box").await;
    let first = side.pids().remove(0);
    let ended = Command::new("kill").arg(&first).status().unwrap();
    assert!(ended.success());
    let lost = until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { .. })
    })
    .await;
    assert!(
        matches!(lost, ComputerConnection::NotConnected { trying_again: true, ref problem } if problem.message.contains("was lost")),
        "{lost:?}"
    );
    about(&computers).await;
    assert_eq!(side.pids().len(), 2);
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crewdeck_that_is_not_running_there_is_told_and_found_when_it_starts() {
    let side = FarSide::start();
    let computers = side.computers();
    let nothing = problem(&computers, "box").await;
    assert!(
        nothing.message.contains("crewdeck is not running on box"),
        "{nothing:?}"
    );

    let core = side.start_crewdeck();
    add(&computers, "box").await;
    drop(core);
    let id = computers.list()[0].id;
    computers.check_again(id).unwrap();
    until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { problem, .. } if problem.message.contains("is not running"))
    })
    .await;
    let _core = side.start_crewdeck();
    computers.check_again(id).unwrap();
    about(&computers).await;
    assert_eq!(side.pids().len(), 2);
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_key_that_is_unknown_or_changed_is_never_accepted() {
    let side = FarSide::start();
    let computers = side.computers();
    fs::remove_file(side.path("known")).unwrap();
    for address in ["box", "far"] {
        let unknown = problem(&computers, address).await;
        assert!(
            unknown.message.contains("does not know the host key"),
            "{unknown:?}"
        );
        assert_eq!(unknown.command, Some(format!("ssh {address}")));
        assert!(!side.path("known").exists());
    }

    side.knows("other-host.pub");
    let before = fs::read(side.path("known")).unwrap();
    for address in ["box", "far"] {
        let changed = problem(&computers, address).await;
        assert!(changed.message.contains("is not the one"), "{changed:?}");
        assert_eq!(changed.command, Some(format!("ssh {address}")));
    }
    assert_eq!(fs::read(side.path("known")).unwrap(), before);
    assert!(side.pids().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_shows_the_command_to_run_and_asks_for_nothing() {
    let side = FarSide::start();
    fs::write(side.path("authorized_keys"), "").unwrap();
    let computers = side.computers();
    let refused = problem(&computers, "box").await;
    assert!(
        refused.message.contains("refused the sign-in"),
        "{refused:?}"
    );
    assert_eq!(refused.command.as_deref(), Some("ssh box"));
    assert!(computers.list().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_that_may_only_start_the_connection_is_enough() {
    let side = FarSide::start();
    let _core = side.start_crewdeck();
    let key = fs::read_to_string(side.path("id.pub")).unwrap();
    let only = format!("restrict,command=\"crewdeck-cli connect\" {key}");
    fs::write(side.path("authorized_keys"), only).unwrap();
    let computers = side.computers();
    add(&computers, "box").await;
    about(&computers).await;
    computers.stop().await;
}

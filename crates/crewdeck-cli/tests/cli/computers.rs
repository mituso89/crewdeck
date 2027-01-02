#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

mod copies;
mod moving;
mod one_window;
mod runs_on;

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crewdeck_core::{
    AgentProfiles, Computers, Core, CoreParts, Host, MemorySecretStore, RemoteAccess, SshSetup,
};
use crewdeck_store::Store;
use crewdeck_types::{
    AboutComputer, AddComputer, AddedComputer, AgentKind, ComputerConnection, ComputerProblem,
    DeviceId, NotificationProblem, UpdateComputer, UpdateThere, UpdatedComputer,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::support::{
    CoreRun, cli_command, immediate_turn, run_cli, scripted_core_command, start_command,
    wait_for_ready,
};

const WAIT: Duration = Duration::from_secs(30);

struct QuietHost;

impl Host for QuietHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

struct FarSide {
    dir: TempDir,
    port: u16,
    server: Child,
    agent: Child,
}

impl Drop for FarSide {
    fn drop(&mut self) {
        for child in [&mut self.server, &mut self.agent] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl FarSide {
    fn start() -> Self {
        Self::with_server_settings("")
    }

    fn with_server_settings(more: &str) -> Self {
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
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nStrictModes no\nUsePAM no\nPasswordAuthentication no\nPidFile none\nSetEnv PATH={}:/usr/bin:/bin HOME={} XDG_DATA_HOME={}\n{more}",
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
        let agent = Command::new("ssh-agent")
            .args(["-D", "-a", &at("agent")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        while !Path::new(&at("agent")).exists() {
            assert!(Instant::now() < deadline, "ssh-agent did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let side = Self {
            dir,
            port,
            server,
            agent,
        };
        let common = format!(
            "  HostName 127.0.0.1\n  Port {port}\n  IdentityFile {}\n  IdentitiesOnly yes\n  UserKnownHostsFile {}\n  StrictHostKeyChecking accept-new\n  IdentityAgent {}\n  ForwardAgent yes\n",
            side.path("id").display(),
            side.path("known").display(),
            side.path("agent").display(),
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

    fn says_an_older_connection_version(&self) {
        let cli = self.path("bin/crewdeck-cli");
        let text = format!(
            "#!/bin/sh\n'{}' \"$@\" | sed -u '1s/\"crewdeckLink\":[0-9]*/\"crewdeckLink\":1/g'\n",
            env!("CARGO_BIN_EXE_crewdeck-cli")
        );
        fs::write(cli, text).unwrap();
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

    fn change_settings(&self, change: &str) {
        let database =
            rusqlite::Connection::open(self.data_dir().join(crewdeck_core::DB_FILE)).unwrap();
        assert_eq!(database.execute(change, []).unwrap(), 1);
    }

    fn start_crewdeck_that_lets_computers_in(&self) -> CoreRun {
        let core = self.start_crewdeck();
        wait_for_ready(&core);
        self.let_computers_in("on");
        core
    }

    fn let_computers_in(&self, state: &str) {
        let output = run_cli(&self.data_dir(), &["let-computers-in", state]);
        assert!(output.status.success(), "{output:?}");
    }

    fn start_crewdeck(&self) -> CoreRun {
        self.start_crewdeck_with(&json!([immediate_turn()]))
    }

    fn start_crewdeck_with(&self, assistant_turns: &Value) -> CoreRun {
        fs::create_dir_all(self.path("core")).unwrap();
        let crew_turns = json!([immediate_turn()]);
        let mut command = scripted_core_command(
            &self.path("core"),
            &self.data_dir(),
            assistant_turns,
            &crew_turns,
            &["swe-2-1-medium"],
        );
        command
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("home/.config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_SSH")
            .env(
                "GIT_SSH_COMMAND",
                format!("ssh -F '{}'", self.path("ssh/config").display()),
            );
        let core = start_command(&self.path("core"), command);
        wait_for_ready(&core);
        core
    }

    fn reasons_of_refusals(&self) -> Vec<String> {
        let mut command = cli_command(&self.data_dir());
        let mut connect = command
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        connect
            .stdin
            .take()
            .unwrap()
            .write_all(b"{\"id\":1,\"ask\":{\"kind\":\"changed\",\"after\":null}}\n{\"id\":2,\"ask\":{\"kind\":\"about\"}}\n")
            .unwrap();
        let output = connect.wait_with_output().unwrap();
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .skip(1)
            .map(|line| {
                let answer: Value = serde_json::from_str(line).unwrap();
                assert_eq!(answer["result"]["kind"], "refused", "{answer}");
                answer["result"]["reason"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    fn runs_a_newer_connection_version(&self) {
        let control = self.data_dir().join(crewdeck_core::CONTROL_FILE);
        let mut text: Value = serde_json::from_slice(&fs::read(&control).unwrap()).unwrap();
        let newer = text["running"]["crewdeckLink"].as_u64().unwrap() + 1;
        text["running"] = json!({ "crewdeckLink": newer, "version": "9.9.9" });
        fs::write(&control, text.to_string()).unwrap();
    }

    fn answer_to(&self, ask: &Value) -> Option<Value> {
        let mut connect = cli_command(&self.data_dir())
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut input = connect.stdin.take().unwrap();
        writeln!(input, "{}", json!({ "id": 1, "ask": ask })).unwrap();
        let answer = BufReader::new(connect.stdout.take().unwrap())
            .lines()
            .nth(1)
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap());
        drop(input);
        connect.wait().unwrap();
        answer
    }

    fn pids(&self) -> Vec<String> {
        let pids = fs::read_to_string(self.path("pids")).unwrap_or_default();
        pids.lines().map(str::to_owned).collect()
    }

    fn computers(&self) -> Computers {
        let here = self.path("here");
        fs::create_dir_all(&here).unwrap();
        let core = self.core_here(AgentProfiles::default());
        let setup = SshSetup {
            program: "ssh".into(),
            user_config: Some(self.path("ssh/config")),
            system_config: None,
            folder: here.join("computers"),
            remote_access: RemoteAccess::only_from(here.join("policy.json")),
        };
        Computers::new(&core, setup)
    }

    fn core_here(&self, profiles: AgentProfiles) -> Arc<Core> {
        Self::core_in(self.path("here"), profiles)
    }

    fn core_in(here: PathBuf, profiles: AgentProfiles) -> Arc<Core> {
        Arc::new(Core::new(CoreParts {
            store: Arc::new(Store::open(here.join("crewdeck.db")).unwrap()),
            data_dir: here.clone(),
            device_id: DeviceId::new(),
            remote_access: RemoteAccess::only_from(here.join("policy.json")),
            check_root: here,
            secrets: Arc::new(MemorySecretStore::default()),
            service_secrets: Arc::new(MemorySecretStore::default()),
            profiles,
            check_profiles: HashMap::new(),
            inside_wsl: false,
            host: Arc::new(QuietHost),
        }))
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
        AddedComputer::NotAdded { problem, .. } => problem,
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
    let _core = side.start_crewdeck_that_lets_computers_in();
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
    let _core = side.start_crewdeck_that_lets_computers_in();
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
    let _core = side.start_crewdeck_that_lets_computers_in();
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
        matches!(lost, ComputerConnection::NotConnected { trying_again: true, ref problem, .. } if problem.message.contains("was lost")),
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

    let core = side.start_crewdeck_that_lets_computers_in();
    add(&computers, "box").await;
    drop(core);
    let id = computers.list()[0].id;
    computers.check_again(id).unwrap();
    until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { problem, .. } if problem.message.contains("is not running"))
    })
    .await;
    let _core = side.start_crewdeck_that_lets_computers_in();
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
async fn a_crewdeck_whose_setting_is_off_refuses_every_question_and_is_not_added() {
    let side = FarSide::start();
    let _core = side.start_crewdeck();
    let computers = side.computers();
    let refused = problem(&computers, "box").await;
    assert!(
        refused
            .message
            .contains("crewdeck on box does not let other computers in"),
        "{refused:?}"
    );
    assert_eq!(refused.command, None);
    assert!(computers.list().is_empty());
    let after_restart = side.computers();
    after_restart.start().await.unwrap();
    assert!(after_restart.list().is_empty());

    assert_eq!(side.reasons_of_refusals(), ["turnedOff", "turnedOff"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_switch_off_refuses_a_computer_that_is_already_connected() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let computers = side.computers();
    add(&computers, "box").await;
    let id = computers.list()[0].id;
    side.let_computers_in("off");
    computers.check_again(id).unwrap();
    until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { problem, .. } if problem.message.contains("run crewdeck-cli let-computers-in on"))
    })
    .await;
    side.let_computers_in("on");
    computers.check_again(id).unwrap();
    about(&computers).await;
    assert_eq!(side.pids().len(), 1);
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_cannot_be_read_lets_no_computer_in() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    side.change_settings("DELETE FROM app_settings");
    assert_eq!(side.reasons_of_refusals(), ["turnedOff", "turnedOff"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_that_prints_words_without_a_line_break_still_connects() {
    let side = FarSide::with_server_settings(
        "ForceCommand printf 'Welcome back'; exec sh -c \"$SSH_ORIGINAL_COMMAND\"\n",
    );
    let _core = side.start_crewdeck_that_lets_computers_in();
    let computers = side.computers();
    let AddedComputer::Added { .. } = add(&computers, "box").await else {
        panic!("not added");
    };
    assert_eq!(about(&computers).await.version, env!("CARGO_PKG_VERSION"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_ends_the_sign_in_after_too_many_keys_counts_as_refused() {
    let side = FarSide::with_server_settings("MaxAuthTries 1\n");
    fs::write(side.path("authorized_keys"), "").unwrap();
    let computers = side.computers();
    let refused = problem(&computers, "box").await;
    assert!(
        refused.message.contains("refused the sign-in"),
        "{refused:?}"
    );
    assert_eq!(refused.command.as_deref(), Some("ssh box"));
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
    let _core = side.start_crewdeck_that_lets_computers_in();
    let key = fs::read_to_string(side.path("id.pub")).unwrap();
    let only = format!("restrict,command=\"crewdeck-cli connect\" {key}");
    fs::write(side.path("authorized_keys"), only).unwrap();
    let computers = side.computers();
    add(&computers, "box").await;
    about(&computers).await;
    computers.stop().await;
}

fn command_to_run(problem: &ComputerProblem) -> &str {
    match &problem.update {
        Some(UpdateThere::Command {
            command,
            start_again: true,
        }) => command,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cli_with_an_older_connection_version_is_named_with_the_command_to_update_it() {
    let side = FarSide::start();
    side.says_an_older_connection_version();
    let computers = side.computers();
    let asleep = problem(&computers, "box").await;
    assert!(
        asleep.message.contains("Update crewdeck on box.")
            && asleep.message.contains("crewdeck is not running on box"),
        "{asleep:?}"
    );
    assert_eq!(asleep.update, None);

    let _core = side.start_crewdeck_that_lets_computers_in();
    let older = problem(&computers, "box").await;
    assert!(
        older.message.ends_with("Update crewdeck on box."),
        "{older:?}"
    );
    let command = command_to_run(&older);
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        command.contains(&format!(
            "/releases/download/v{version}/crewdeck-cli_{version}_linux_"
        )),
        "{command}"
    );
    assert!(!command.contains("sudo"), "{command}");
    assert!(computers.list().is_empty());

    let input = UpdateComputer {
        address: "box".to_owned(),
    };
    let UpdatedComputer::NotUpdated { problem } = computers.update_there(&input).await.unwrap()
    else {
        panic!("a crewdeck without an updater was updated");
    };
    assert_eq!(problem, older);

    side.let_computers_in("off");
    let refused = self::problem(&computers, "box").await;
    assert_eq!(refused.update, None);
    assert!(
        refused.message.contains("does not let other computers in"),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_crewdeck_newer_than_its_cli_gets_no_question_but_the_one_about_an_update() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let about = json!({ "kind": "about" });
    let update = json!({ "kind": "update", "start": false });
    let kind = |ask| {
        side.answer_to(ask)
            .map(|answer| answer["result"]["kind"].clone())
    };
    assert_eq!(kind(&about), Some(json!("about")));
    let computers = side.computers();
    add(&computers, "box").await;
    self::about(&computers).await;

    side.runs_a_newer_connection_version();
    assert_eq!(kind(&about), None);
    assert_eq!(kind(&update), Some(json!("update")));
    computers.check_again(computers.list()[0].id).unwrap();
    let found = until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { problem, .. } if problem.versions_differ)
    })
    .await;
    let ComputerConnection::NotConnected { problem, .. } = found else {
        panic!("{found:?}");
    };
    assert!(
        problem
            .message
            .contains("how to update crewdeck-cli on box"),
        "{problem:?}"
    );
    assert_eq!(problem.update, None);
    computers.stop().await;
}

#[test]
fn only_a_service_on_the_default_data_folder_is_one_the_command_can_start_again() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let systemctl = side.path("systemd/systemctl");
    fs::create_dir_all(side.path("systemd/user")).unwrap();
    fs::write(
        &systemctl,
        "#!/bin/sh\ncase \"$*\" in *ActiveState*) echo active;; *UnitFileState*) echo enabled;; esac\n",
    )
    .unwrap();
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).unwrap();
    let folder = side.data_dir().canonicalize().unwrap();
    fs::write(
        side.path("systemd/user/crewdeck.service"),
        format!(
            "[Service]\nExecStart=:\"/bin/crewdeck-cli\" --data-dir \"{}\" run\n",
            folder.display()
        ),
    )
    .unwrap();

    for (data_home, runs_as_service) in [("data", true), ("other-data", false)] {
        let mut command = cli_command(&side.data_dir());
        let mut connect = command
            .arg("connect")
            .env("XDG_CONFIG_HOME", side.dir.path())
            .env("XDG_DATA_HOME", side.path(data_home))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", side.path("systemd").display()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = connect.stdin.take().unwrap();
        input
            .write_all(b"{\"id\":1,\"ask\":{\"kind\":\"update\",\"start\":false}}\n")
            .unwrap();
        let answer = BufReader::new(connect.stdout.take().unwrap())
            .lines()
            .nth(1)
            .unwrap()
            .unwrap();
        drop(input);
        connect.wait().unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(
            answer["result"]["cli"]["runsAsService"], runs_as_service,
            "{data_home}: {answer}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_crewdeck_that_is_older_than_its_cli_does_not_fit_until_it_starts_again() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let control = side.data_dir().join(crewdeck_core::CONTROL_FILE);
    let mut text: Value = serde_json::from_slice(&fs::read(&control).unwrap()).unwrap();
    text["running"] = json!({ "crewdeckLink": 1, "version": "0.1.0" });
    fs::write(&control, text.to_string()).unwrap();
    let computers = side.computers();
    let older = problem(&computers, "box").await;
    assert!(
        older.message.contains("crewdeck 0.1.0 on box") && older.update.is_some(),
        "{older:?}"
    );

    drop(core);
    let _core = side.start_crewdeck_that_lets_computers_in();
    add(&computers, "box").await;
    about(&computers).await;
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_there_ends_the_connection_and_names_the_reason_here() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let computers = side.computers();
    add(&computers, "box").await;
    about(&computers).await;
    let policy = side.data_dir().join("policy.json");
    fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    until(&computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { problem, .. } if problem.still_runs && problem.message.starts_with("crewdeck on box lets no other computer in. It says: remote access is turned off on this computer by "))
    })
    .await;
    assert_eq!(side.reasons_of_refusals(), ["offByPolicy", "offByPolicy"]);

    let shown = run_cli(&side.data_dir(), &["let-computers-in"]);
    let error = String::from_utf8_lossy(&shown.stderr);
    assert!(
        !shown.status.success() && error.contains("other computers are not let in"),
        "{shown:?}"
    );
    let on = run_cli(&side.data_dir(), &["let-computers-in", "on"]);
    let error = String::from_utf8_lossy(&on.stderr);
    assert!(
        !on.status.success() && error.contains("remote access is turned off"),
        "{on:?}"
    );

    fs::remove_file(policy).unwrap();
    about(&computers).await;
    computers.stop().await;
}

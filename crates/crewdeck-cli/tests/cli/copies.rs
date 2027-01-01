#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_types::{
    ComputerCopy, ComputerId, ComputerView, CoreAnswer, CoreCommand, TakenOver, TakenOverProject,
};

use super::*;
use crate::support::{
    fake_agent_path, git_output, init_repo, read_log_lines, received_prompts, run_git, write_script,
};

const SECRET: &str = "a-value-that-stays-there";
const EDIT: &str = "an edit that was not committed";

fn start_a_crewmate() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt","brief":"add hello.txt"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}","prompt":"create hello.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn commit_and_go_on_editing() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
            {"type":"run","program":"git","args":["add","hello.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add hello.txt"
            ]},
            {"type":"writeFile","path":"hello.txt","contents":EDIT},
            {"type":"writeFile","path":".env","contents":format!("KEY={SECRET}\n")}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn go_on_with_the_task() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"read_state","arguments":{},"saveAs":"state"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{state.tasks.0.task.id}}","prompt":"go on with the work"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn commit_more() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"more.txt","contents":"more\n"},
            {"type":"run","program":"git","args":["add","more.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add more.txt"
            ]}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

struct TwoComputers {
    side: FarSide,
    core: Option<CoreRun>,
    here: Computers,
    id: ComputerId,
}

impl Drop for TwoComputers {
    fn drop(&mut self) {
        self.cut_the_power();
    }
}

impl TwoComputers {
    async fn with_a_copy() -> Self {
        let side = FarSide::start();
        init_repo(&side.path("seed"));
        run_git(
            side.dir.path(),
            &["clone", "-q", "--bare", "seed", "origin.git"],
        );
        let origin = side.path("origin.git").display().to_string();
        run_git(side.dir.path(), &["clone", "-q", &origin, "harbor"]);
        fs::create_dir_all(side.path("core")).unwrap();
        let turns = json!([start_a_crewmate(), immediate_turn(), immediate_turn()]);
        let crew = json!([commit_and_go_on_editing()]);
        let core = start_core(&side.path("core"), &side.data_dir(), &turns, &crew);
        side.let_computers_in("on");
        let harbor = side.path("harbor").display().to_string();
        let said = run_cli(
            &side.data_dir(),
            &["say", "add hello.txt", "--project", &harbor],
        );
        assert!(said.status.success(), "{said:?}");

        let here = computers_with_agents(&side);
        add(&here, "box").await;
        let id = here.list()[0].id;
        let two = Self {
            side,
            core: Some(core),
            here,
            id,
        };
        two.until_the_commit_is_there();
        two.here.set_copy(two.id, true).await.unwrap();
        two.when_copied().await;
        two
    }

    fn until_the_commit_is_there(&self) {
        let worktrees = self.side.data_dir().join("worktrees");
        crate::support::wait_for(
            || {
                fs::read_dir(&worktrees)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|worktree| worktree.path().join(".env").exists())
            },
            "the work of the crewmate",
        );
    }

    fn cut_the_power(&mut self) {
        if let Some(mut core) = self.core.take() {
            let _ = core.child.kill();
            let _ = core.child.wait();
        }
    }

    fn start_there_again(&mut self) {
        let core = crate::support::launch_core(&self.side.path("core"), &self.side.data_dir());
        wait_for_ready(&core);
        self.core = Some(core);
    }

    async fn when(&self, what: impl Fn(&ComputerView) -> bool) -> ComputerView {
        let mut changes = self.here.subscribe();
        let seen = async {
            loop {
                let list = self.here.list();
                if let Some(computer) = list.into_iter().find(&what) {
                    return computer;
                }
                changes.changed().await.unwrap();
            }
        };
        match tokio::time::timeout(WAIT, seen).await {
            Ok(computer) => computer,
            Err(_) => panic!("{:#?}", self.here.list()),
        }
    }

    async fn when_copied(&self) -> ComputerView {
        self.when(|computer| matches!(computer.copy, ComputerCopy::InSync { .. }))
            .await
    }

    async fn when_out_of_reach(&self) -> ComputerView {
        self.when(|computer| matches!(computer.connection, ComputerConnection::NotConnected { .. }))
            .await
    }

    async fn when_told(&self) -> Option<TakenOver> {
        let computer = self
            .when(|computer| matches!(computer.copy, ComputerCopy::TakenOver { told: true, .. }))
            .await;
        match computer.copy {
            ComputerCopy::TakenOver { there, .. } => there,
            _ => None,
        }
    }

    fn project(&self) -> TakenOverProject {
        match self.here.list().remove(0).copy {
            ComputerCopy::TakenOver { mut projects, .. } => projects.remove(0),
            other => panic!("{other:?}"),
        }
    }
}

fn computers_with_agents(side: &FarSide) -> Computers {
    let here = side.path("here");
    fs::create_dir_all(&here).unwrap();
    let scripted = |name: &str, turns: &Value| {
        let script = here.join(format!("{name}-script.json"));
        write_script(&script, name, &["swe-2-1-medium", "sonnet"], turns);
        let mut launch = Launch::new(fake_agent_path());
        launch.args = vec![
            "--script".to_owned(),
            script.display().to_string(),
            "--log".to_owned(),
            here.join(format!("{name}.jsonl")).display().to_string(),
        ];
        move |mut profile: AgentProfile| {
            profile.launch = launch.clone();
            profile
        }
    };
    let quiet = immediate_turn();
    let assistant = scripted("assistant", &json!([go_on_with_the_task(), quiet, quiet]));
    let crewmate = scripted("crewmate", &json!([commit_more()]));
    let profiles = AgentProfiles {
        devin_assistant: assistant(AgentProfile::devin()),
        claude_assistant: assistant(AgentProfile::claude()),
        claude_program: "claude".into(),
        crew: AgentKind::ALL
            .map(|agent| crewmate(AgentProfile::for_agent(agent)))
            .to_vec(),
    };
    let setup = SshSetup {
        program: "ssh".into(),
        user_config: Some(side.path("ssh/config")),
        system_config: None,
        folder: here.join("computers"),
    };
    Computers::new(&side.core_here(profiles), setup)
}

fn files_in(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files_in(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn holds(path: &Path, text: &str) -> bool {
    let bytes = fs::read(path).unwrap();
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_power_cut_the_work_goes_on_here_and_the_old_computer_stops() {
    let mut two = TwoComputers::with_a_copy().await;
    let copy = two.side.path("here/copies").join(two.id.to_string());
    let files = files_in(&copy);
    assert!(
        files
            .iter()
            .any(|file| file.extension().is_some_and(|end| end == "bundle")),
        "{files:?}"
    );
    for file in &files {
        assert!(!holds(file, SECRET), "{}", file.display());
        assert!(!holds(file, EDIT), "{}", file.display());
    }
    assert!(two.here.take_over(two.id).await.is_err());

    two.cut_the_power();
    let lost = two.when_out_of_reach().await;
    assert!(matches!(lost.copy, ComputerCopy::From { .. }), "{lost:?}");
    let set_version = |version: i64| {
        let database = rusqlite::Connection::open(copy.join("crewdeck.db")).unwrap();
        let before = database
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap();
        database
            .pragma_update(None, "user_version", version)
            .unwrap();
        before
    };
    let version = set_version(9999);
    let newer = two.here.take_over(two.id).await.unwrap_err();
    assert!(newer.message.contains("newer crewdeck"), "{newer:?}");
    assert!(two.here.list()[0].copy != ComputerCopy::Off);
    set_version(version);

    let taken = two.here.take_over(two.id).await.unwrap();
    assert_eq!(taken[0].name, "box (taken over)");
    let project = two.project();
    assert_eq!((project.folder, project.open_tasks), (None, 1));
    assert!(!two.side.path("here/assistant.jsonl").exists());

    let clones = two.side.path("here/clones");
    fs::create_dir_all(&clones).unwrap();
    two.here
        .clone_project(two.id, project.id, &clones)
        .await
        .unwrap();
    let project = two.project();
    assert_eq!(project.problems, Vec::<String>::new());
    assert!(
        project
            .folder
            .is_some_and(|folder| folder.ends_with("origin"))
    );
    let log = two.side.path("here/assistant.jsonl");
    crate::support::wait_for(
        || {
            let prompts = received_prompts(&read_log_lines(&log));
            prompts
                .iter()
                .any(|prompt| prompt.contains("spawn_crewmate"))
        },
        "the assistant here to hear that the crewmate is gone",
    );
    two.when(|computer| matches!(computer.connection, ComputerConnection::Connected { .. }))
        .await;
    let snapshot = one_window::seen(&two.here, |view| !view.tasks.is_empty());
    let task_id = snapshot.await.snapshot.tasks[0].id;
    let worktree = two
        .side
        .path("here/taken-over")
        .join(two.id.to_string())
        .join("worktrees")
        .join(task_id.to_string());
    let hello = fs::read_to_string(worktree.join("hello.txt")).unwrap();
    assert_eq!(hello, "hello\n");
    assert!(!worktree.join(".env").exists());
    crate::support::wait_for(
        || git_output(&worktree, &["log", "--format=%s", "-2"]) == "Add more.txt\nAdd hello.txt",
        "the new crewmate to go on with the commits",
    );
    let open = two.here.remove(two.id).await.unwrap_err();
    assert!(open.message.contains("unfinished"), "{open:?}");

    two.start_there_again();
    let there = two.when_told().await.unwrap();
    assert_eq!(there.number, 1);
    let missed: Vec<_> = there.missed.iter().map(|missed| &missed.text).collect();
    assert!(
        missed
            .iter()
            .any(|text| text.contains("Edits that were not committed")),
        "{missed:?}"
    );
    let core = two.core.as_ref().unwrap();
    crate::support::wait_for(
        || core.stdout().contains("another computer took over"),
        "the old crewdeck to stop its agents",
    );
    let refused = run_cli(
        &two.side.data_dir(),
        &["say", "go on", "--project", "harbor"],
    );
    assert!(!refused.status.success(), "{refused:?}");

    two.cut_the_power();
    two.start_there_again();
    let tasks = run_cli(&two.side.data_dir(), &["tasks", "--json"]);
    assert_eq!(String::from_utf8_lossy(&tasks.stdout).trim(), "[]");
    assert!(two.side.data_dir().join("set-aside/1/crewdeck.db").exists());
    two.until_the_commit_is_there();
    two.here.stop().await;

    two.here = computers_with_agents(&two.side);
    two.here.start().await.unwrap();
    let kept = two.here.list().remove(0);
    let ComputerCopy::TakenOver {
        working,
        told,
        there,
        ..
    } = kept.copy
    else {
        panic!("{kept:?}");
    };
    assert!(working && told && there.is_some());
    one_window::seen(&two.here, |view| view.tasks.len() == 1).await;
    add(&two.here, "box").await;
    assert_eq!(two.here.list().len(), 2);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_follows_each_change_and_is_deleted_when_it_is_switched_off() {
    let two = TwoComputers::with_a_copy().await;
    let first = two.when_copied().await;
    let harbor = two.side.path("harbor").display().to_string();
    let database = two
        .side
        .path("here/copies")
        .join(two.id.to_string())
        .join("crewdeck.db");
    let said = run_cli(
        &two.side.data_dir(),
        &["say", "one more wish", "--project", &harbor],
    );
    assert!(said.status.success(), "{said:?}");
    crate::support::wait_for(|| holds(&database, "one more wish"), "the newer copy");
    let second = two.when(|computer| {
        matches!(computer.copy, ComputerCopy::InSync { .. }) && computer.copy != first.copy
    });
    second.await;

    let off = two.here.set_copy(two.id, false).await.unwrap();
    assert_eq!(off[0].copy, ComputerCopy::Off);
    assert!(!database.exists());
    let there = || async {
        match two.here.request(two.id, CoreCommand::Copies).await {
            Ok(CoreAnswer::Copies(copies)) => copies.holders.len(),
            other => panic!("{:?}", other.err()),
        }
    };
    let deadline = Instant::now() + WAIT;
    while there().await > 0 {
        assert!(Instant::now() < deadline, "the copy is still known there");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_old_computer_hears_of_the_take_over_first_also_at_another_address() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    let config = two.side.path("ssh/config");
    let addresses = fs::read_to_string(&config).unwrap();
    let other_address = addresses.replacen("Host box", "Host attic", 1);
    fs::write(&config, other_address).unwrap();
    two.start_there_again();
    let held = run_cli(&two.side.data_dir(), &["copies", "list"]);
    let held = String::from_utf8_lossy(&held.stdout).into_owned();
    assert!(held.contains("nothing leaves this computer"), "{held}");

    add(&two.here, "attic").await;
    let there = two.when_told().await.unwrap();
    assert_eq!(there.number, 1);
    two.here.stop().await;
}

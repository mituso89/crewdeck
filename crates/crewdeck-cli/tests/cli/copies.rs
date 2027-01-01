#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::{Seek, SeekFrom};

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

fn start_two_crewmates(crew_script: &Path) -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt","brief":"add hello.txt"
            },"saveAs":"first"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{first.task.id}}","prompt":"create hello.txt and commit it"
            }},
            {"type":"run","program":"sed","args":["-i","s/crew-session/second-session/",crew_script]},
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt for dev","brief":"add hello.txt on dev"
            },"saveAs":"second"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{second.task.id}}","prompt":"create hello.txt and commit it",
                "base":"dev"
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
        Self::with_a_copy_of(1, |_| start_a_crewmate()).await
    }

    async fn with_a_copy_of(tasks: usize, started_by: fn(&Path) -> Value) -> Self {
        let side = FarSide::start();
        init_repo(&side.path("seed"));
        run_git(&side.path("seed"), &["branch", "dev"]);
        run_git(
            side.dir.path(),
            &["clone", "-q", "--bare", "seed", "origin.git"],
        );
        let origin = side.path("origin.git").display().to_string();
        run_git(side.dir.path(), &["clone", "-q", &origin, "harbor"]);
        run_git(&side.path("harbor"), &["branch", "dev", "origin/dev"]);
        fs::create_dir_all(side.path("core")).unwrap();
        let turns = json!([
            started_by(&side.path("core/crew-script.json")),
            immediate_turn(),
            immediate_turn()
        ]);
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
        two.until_the_commits_are_there(tasks);
        two.here.set_copy(two.id, true).await.unwrap();
        two.when_copied().await;
        two
    }

    fn until_the_commits_are_there(&self, tasks: usize) {
        let worktrees = self.side.data_dir().join("worktrees");
        crate::support::wait_for(
            || {
                fs::read_dir(&worktrees)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|worktree| worktree.path().join(".env").exists())
                    .count()
                    == tasks
            },
            "the work of the crewmates",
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

    fn copy_folder(&self) -> PathBuf {
        self.side.path("here/copies").join(self.id.to_string())
    }

    fn database_of_the_copy(&self) -> PathBuf {
        let list = fs::read(self.copy_folder().join("copy.json")).unwrap();
        let list: Value = serde_json::from_slice(&list).unwrap();
        let copy = list["copy"].as_str().unwrap();
        self.copy_folder().join(format!("{copy}.db"))
    }

    fn say_there(&self, text: &str) {
        let harbor = self.side.path("harbor").display().to_string();
        let said = run_cli(&self.side.data_dir(), &["say", text, "--project", &harbor]);
        assert!(said.status.success(), "{said:?}");
    }

    fn task_with_base(&self, base: &str) -> String {
        let bases = git_output(
            &self.side.path("harbor"),
            &["config", "--get-regexp", "crewdeck-base"],
        );
        let line = bases.lines().find(|line| line.ends_with(base)).unwrap();
        line.split('/').nth(2).unwrap().to_owned()
    }

    fn taken_worktrees(&self) -> PathBuf {
        self.side
            .path("here/taken-over")
            .join(self.id.to_string())
            .join("worktrees")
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

fn refs_in(repo: &Path) -> String {
    git_output(repo, &["for-each-ref"])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_between_the_pages_and_the_commits_leaves_the_earlier_copy_whole() {
    let mut two = TwoComputers::with_a_copy().await;
    let harbor = two.side.path("harbor");
    let branch = format!(
        "refs/heads/crewdeck/work/{}/task",
        two.task_with_base("main")
    );
    let amended = two.side.path("amended");
    let place = amended.display().to_string();
    run_git(
        &harbor,
        &["worktree", "add", "-q", "--detach", &place, &branch],
    );
    fs::write(amended.join("hello.txt"), "hello again\n").unwrap();
    run_git(
        &amended,
        &[
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-a",
            "--amend",
            "-m",
            "Add hello.txt again",
        ],
    );
    let commit = git_output(&amended, &["rev-parse", "HEAD"]);
    let blob = git_output(&amended, &["rev-parse", "HEAD:hello.txt"]);
    let (folder, name) = blob.split_at(2);
    fs::remove_file(harbor.join(".git/objects").join(folder).join(name)).unwrap();
    run_git(&harbor, &["update-ref", &branch, &commit]);
    two.say_there("a wish that came too late");
    two.when(|computer| {
        matches!(
            computer.copy,
            ComputerCopy::From {
                problem: Some(_),
                ..
            }
        )
    })
    .await;

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    one_window::seen(&two.here, |view| !view.tasks.is_empty()).await;
    let conversation = two.here.request(two.id, CoreCommand::Conversation).await;
    let Ok(CoreAnswer::Conversation(conversation)) = conversation else {
        panic!("no conversation");
    };
    let said: Vec<_> = conversation
        .messages
        .iter()
        .map(|said| &said.text)
        .collect();
    assert_eq!(said, ["add hello.txt"]);
    let clones = two.side.path("here/clones");
    fs::create_dir_all(&clones).unwrap();
    let project = two.project();
    two.here
        .clone_project(two.id, project.id, &clones)
        .await
        .unwrap();
    assert_eq!(two.project().problems, Vec::<String>::new());
    let worktree = two.taken_worktrees().join(two.task_with_base("main"));
    let hello = fs::read_to_string(worktree.join("hello.txt")).unwrap();
    assert_eq!(hello, "hello\n");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_not_accepted_keeps_nothing_and_the_right_one_gets_all_commits() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    let origin = two.side.path("origin.git").display().to_string();
    let clone = |name: &str, more: &[&str]| {
        let mut args = vec!["clone", "-q"];
        args.extend(more);
        args.extend([origin.as_str(), name]);
        run_git(two.side.dir.path(), &args);
        two.side.path(name)
    };
    let without_dev = clone("without-dev", &["--single-branch", "--branch", "main"]);
    let in_use = clone("in-use", &[]);
    let (first, second) = (two.task_with_base("main"), two.task_with_base("dev"));
    let own_branch = format!("crewdeck/work/{second}/task");
    run_git(&in_use, &["branch", &own_branch]);

    for folder in [&without_dev, &in_use] {
        let before = refs_in(folder);
        let project = two.project();
        two.here
            .set_project_folder(two.id, project.id, folder, false)
            .await
            .unwrap();
        let project = two.project();
        assert_eq!(project.folder, None);
        assert_eq!(project.problems.len(), 1, "{:?}", project.problems);
        assert_eq!(refs_in(folder), before, "{}", folder.display());
        assert_eq!(files_in(&two.taken_worktrees()), Vec::<PathBuf>::new());
    }

    let right = clone("right", &[]);
    let project = two.project();
    two.here
        .set_project_folder(two.id, project.id, &right, false)
        .await
        .unwrap();
    let project = two.project();
    assert_eq!(project.problems, Vec::<String>::new());
    assert!(
        project
            .folder
            .is_some_and(|folder| folder.ends_with("right"))
    );
    for task in [first, second] {
        let hello = two.taken_worktrees().join(task).join("hello.txt");
        assert_eq!(fs::read_to_string(hello).unwrap(), "hello\n");
    }
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_crewdeck_at_the_old_address_does_not_count_as_the_old_one() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    let aside = two.side.path("old-data");
    fs::rename(two.side.data_dir(), &aside).unwrap();
    two.here.take_over(two.id).await.unwrap();
    two.start_there_again();
    two.side.let_computers_in("on");
    let before = two.side.pids().len();
    crate::support::wait_for(
        || {
            let pids = two.side.pids();
            pids.len() > before && !is_running(&pids[before])
        },
        "the other crewdeck to be asked",
    );
    let copy = two.here.list().remove(0).copy;
    assert!(
        matches!(copy, ComputerCopy::TakenOver { told: false, .. }),
        "{copy:?}"
    );

    two.cut_the_power();
    fs::rename(two.side.data_dir(), two.side.path("new-data")).unwrap();
    fs::rename(&aside, two.side.data_dir()).unwrap();
    let config = two.side.path("ssh/config");
    let addresses = fs::read_to_string(&config).unwrap();
    fs::write(&config, addresses.replacen("Host box", "Host attic", 1)).unwrap();
    two.start_there_again();
    add(&two.here, "attic").await;
    assert_eq!(two.when_told().await.unwrap().number, 1);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_power_cut_the_work_goes_on_here_and_the_old_computer_stops() {
    let mut two = TwoComputers::with_a_copy().await;
    let files = files_in(&two.copy_folder());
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
        let database = rusqlite::Connection::open(two.database_of_the_copy()).unwrap();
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
    let worktree = two.taken_worktrees().join(task_id.to_string());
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
    two.until_the_commits_are_there(1);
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
    let damaged = two.database_of_the_copy();
    let length = fs::metadata(&damaged).unwrap().len();
    let mut file = fs::OpenOptions::new().write(true).open(&damaged).unwrap();
    file.seek(SeekFrom::Start(length / 2)).unwrap();
    let zeros = vec![0; usize::try_from(length - length / 2).unwrap()];
    file.write_all(&zeros).unwrap();
    drop(file);
    two.say_there("one more wish");
    let newer_is_whole = || {
        let path = two.database_of_the_copy();
        let copy =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
        copy.and_then(|copy| {
            let health: String = copy.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            let wishes: i64 = copy.query_row(
                "SELECT count(*) FROM inbox_messages WHERE body LIKE '%one more wish%'",
                [],
                |row| row.get(0),
            )?;
            Ok(health == "ok" && wishes == 1)
        })
        .unwrap_or(false)
    };
    crate::support::wait_for(newer_is_whole, "the newer copy");
    let second = two.when(|computer| {
        matches!(computer.copy, ComputerCopy::InSync { .. }) && computer.copy != first.copy
    });
    second.await;

    let off = two.here.set_copy(two.id, false).await.unwrap();
    assert_eq!(off[0].copy, ComputerCopy::Off);
    assert!(!two.copy_folder().exists());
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

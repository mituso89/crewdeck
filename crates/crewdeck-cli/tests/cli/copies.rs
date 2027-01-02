#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::io::{Seek, SeekFrom};
use std::time::UNIX_EPOCH;

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_core::{CopyAnswer, CopyAsk};
use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_store::{LocalMergeDetails, NewMovedTask};
use crewdeck_types::{
    CardId, ComputerCopy, ComputerId, ComputerMoveResult, ComputerMoveView, ComputerView,
    CoreAnswer, CoreCommand, MessageSent, MessageTo, MoveRoute, MoveToComputer, MovedHere,
    SavedStart, SubmitText, TakenOver, TakenOverProject, Task, TaskId, TaskState,
};

use super::*;
use crate::support::{
    core_command, fake_agent_path, git_output, init_repo, read_log_lines, received_prompts,
    run_git, start_command, start_core, write_script,
};

const SECRET: &str = "a-value-that-stays-there";
const EDIT: &str = "an edit that was not committed";
const MAY_MISS: &str = "The copy may miss commits of this task; look at it on the old computer before you delete anything";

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

fn go_on_with_task(place: usize) -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"read_state","arguments":{},"saveAs":"state"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":format!("{{{{state.tasks.{place}.task.id}}}}"),"prompt":"go on with the work"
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

fn ask_for(kind: &str, input: &Value, rule: &str) -> Value {
    json!({
        "type":"permission",
        "toolCall":{
            "toolCallId":input.to_string(),
            "title":input.to_string(),
            "kind":kind,
            "rawInput":input,
            "_meta":{"cognition.ai/permissionRule":rule}
        },
        "options":[
            {"optionId":"allow_once","name":"allow_once","kind":"allow_once"},
            {"optionId":"reject_once","name":"reject_once","kind":"reject_once"}
        ]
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
        if let AddedComputer::NotAdded { problem, .. } = add(&here, "box").await {
            panic!("the other computer was not added: {problem:?}");
        }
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
        let core = start_command(
            &self.side.path("core"),
            core_command(&self.side.path("core"), &self.side.data_dir()),
        );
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
        let lost = self
            .when(|computer| matches!(computer.connection, ComputerConnection::NotConnected { .. }))
            .await;
        if matches!(&lost.connection, ComputerConnection::NotConnected { problem, .. } if problem.still_runs)
        {
            self.here.check_again(self.id).unwrap();
        }
        self.when(|computer| {
            matches!(&computer.connection, ComputerConnection::NotConnected { problem, .. } if !problem.still_runs)
        })
        .await
    }

    async fn when_still_running(&self) -> ComputerView {
        self.when(|computer| {
            matches!(&computer.connection, ComputerConnection::NotConnected { problem, .. } if problem.still_runs)
                && matches!(computer.copy, ComputerCopy::From { .. })
        })
        .await
    }

    async fn when_not_told_because(&self, why: &str) -> String {
        let computer = self
            .when(|computer| {
                matches!(
                    &computer.copy,
                    ComputerCopy::TakenOver { not_told_because: Some(reason), .. } if reason.contains(why)
                )
            })
            .await;
        match computer.copy {
            ComputerCopy::TakenOver {
                not_told_because: Some(reason),
                ..
            } => reason,
            other => panic!("{other:?}"),
        }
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

    fn held_messages(&self) -> Vec<String> {
        match self.here.list().remove(0).copy {
            ComputerCopy::TakenOver { held_messages, .. } => {
                held_messages.into_iter().map(|held| held.text).collect()
            }
            other => panic!("{other:?}"),
        }
    }

    async fn names_the_unchecked_folder(&mut self) {
        self.when_out_of_reach().await;
        self.here.take_over(self.id).await.unwrap();
        self.start_there_again();
        let missed = self.when_told().await.unwrap().missed;
        let unchecked = "could not be checked, look at it before removing that computer's folder";
        let named = missed.iter().any(|missed| {
            missed.task_key.as_deref() == Some("HA-1") && missed.text.contains(unchecked)
        });
        assert!(named, "{missed:?}");
        let listed = run_cli(&self.side.data_dir(), &["copies", "list"]);
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let named = listed
            .lines()
            .any(|line| line.contains("HA-1") && line.contains(unchecked));
        assert!(named, "{listed}");
        self.here.stop().await;
    }

    async fn with_a_resting_task_that_arrived() -> Self {
        let mut two = Self::with_a_copy().await;
        let (store, _, task) = two.while_it_is_off().await;
        store.close().await;
        let worktrees = two.side.data_dir().join("worktrees");
        let worktree = worktrees.join(task.id.to_string());
        run_git(&worktree, &["checkout", "-q", "--", "hello.txt"]);
        fs::remove_file(worktree.join(".env")).unwrap();
        two.start_there_again();
        two.start_here_again().await;
        assert_eq!(two.what_is_left_out().await, Vec::<String>::new());
        two.cut_the_power();
        two.when_out_of_reach().await;
        two
    }

    async fn named_for_the_resting_task(&mut self) -> Vec<String> {
        self.here.take_over(self.id).await.unwrap();
        self.start_there_again();
        let missed = self.when_told().await.unwrap().missed;
        missed
            .into_iter()
            .filter(|missed| missed.task_key.as_deref() == Some("HA-1"))
            .map(|missed| missed.text)
            .collect()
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

    fn put_on_top(&self, upper: &str, lower: &str) {
        let worktrees = self.side.data_dir().join("worktrees");
        let (above, below) = (worktrees.join(upper), worktrees.join(lower));
        commit_all(&below, &["-m", "Not pushed"]);
        let head = git_output(&below, &["rev-parse", "HEAD"]);
        let key = format!("branch.crewdeck/work/{upper}/task.crewdeck-base");
        let base = format!("crewdeck/task/{lower}");
        run_git(&self.side.path("harbor"), &["config", &key, &base]);
        run_git(&above, &["reset", "-q", "--hard", &head]);
        fs::write(above.join("hello.txt"), "on top\n").unwrap();
        commit_all(&above, &["-m", "On top"]);
    }

    fn amend_without_its_file(&self) -> PathBuf {
        let harbor = self.side.path("harbor");
        let task = self.task_with_base("main");
        let branch = format!("refs/heads/crewdeck/work/{task}/task");
        let amended = self.side.path("amended");
        let place = amended.display().to_string();
        run_git(
            &harbor,
            &["worktree", "add", "-q", "--detach", &place, &branch],
        );
        fs::write(amended.join("hello.txt"), "hello again\n").unwrap();
        commit_all(&amended, &["--amend", "-m", "Add hello.txt again"]);
        let commit = git_output(&amended, &["rev-parse", "HEAD"]);
        let blob = git_output(&amended, &["rev-parse", "HEAD:hello.txt"]);
        let (folder, name) = blob.split_at(2);
        let object = harbor.join(".git/objects").join(folder).join(name);
        fs::remove_file(&object).unwrap();
        run_git(&harbor, &["update-ref", &branch, &commit]);
        object
    }

    async fn while_it_is_off(&mut self) -> (Arc<Store>, Git, Task) {
        self.here.stop().await;
        self.cut_the_power();
        let quiet = json!([immediate_turn(), immediate_turn(), immediate_turn()]);
        let script = self.side.path("core/assistant-script.json");
        let models = ["swe-2-1-medium", "sonnet"];
        write_script(&script, "assistant-session", &models, &quiet);
        let data = self.side.data_dir();
        let store = Arc::new(Store::open(data.join(crewdeck_core::DB_FILE)).unwrap());
        let git = Git::new(self.side.path("harbor"), data.join("worktrees"));
        let reader = store.reader().unwrap();
        let project = reader.projects().unwrap().remove(0);
        let task = reader.tasks(project.id).unwrap().remove(0);
        (store, git, task)
    }

    async fn discard_and_start_again(&mut self) -> TaskId {
        let (store, git, old) = self.while_it_is_off().await;
        let worktree = git.open_worktree(old.id).await.unwrap();
        let head = git.inspect(&worktree).await.unwrap().head;
        fs::remove_file(worktree.path.join(".env")).unwrap();
        run_git(&worktree.path, &["checkout", "-q", "--", "hello.txt"]);
        let report = git.discard(&worktree, DiscardUncommitted::No).await;
        let report = report.unwrap();
        let writer = store.writer();
        let merge = LocalMergeDetails {
            branch: Git::branch_name(old.id),
            base: worktree.base,
            head,
        };
        let (kept, saved) = (report.kept.reference, report.saved_head);
        writer
            .record_local_discarded(old.id, CardId::new(), merge, kept, saved)
            .await
            .unwrap();
        writer
            .transition_task(old.id, TaskState::Done, None)
            .await
            .unwrap();
        let data = self.side.data_dir();
        let started = crewdeck_core::start_task_again(&store, &data, old.id).await;
        store.close().await;
        started.unwrap().task.id
    }

    async fn open_a_moved_task(&mut self) -> TaskId {
        let (store, git, old) = self.while_it_is_off().await;
        let worktree = git.open_worktree(old.id).await.unwrap();
        let head = git.inspect(&worktree).await.unwrap().head;
        let fork = git_output(&worktree.path, &["rev-parse", "HEAD~1"]);
        let id = TaskId::new();
        git.keep_arrived(id, "main", &fork, &head, &head)
            .await
            .unwrap();
        let saved = SavedStart {
            from_task_id: id,
            base: "main".to_owned(),
            head: head.clone(),
            start: head,
        };
        Self::open_as_moved(&store, &old, saved).await
    }

    async fn move_there_from(&mut self, folder: &Path) -> (TaskId, [String; 2], String) {
        let (store, there, old) = self.while_it_is_off().await;
        let origin = self.side.path("origin.git").display().to_string();
        let clone = folder.display().to_string();
        run_git(self.side.dir.path(), &["clone", "-q", &origin, &clone]);
        let own = Git::new(folder, self.side.path("own-tasks"));
        let id = TaskId::new();
        let worktree = own.create_worktree(id, "main").await.unwrap().path;
        fs::write(worktree.join("hello.txt"), "hello\n").unwrap();
        run_git(&worktree, &["add", "hello.txt"]);
        commit_all(&worktree, &["-m", "Add hello.txt"]);
        fs::write(worktree.join("hello.txt"), EDIT).unwrap();

        let work = own.moving_work(id).await.unwrap();
        let sent = "refs/heads/sent";
        run_git(folder, &["update-ref", sent, &work.start]);
        let harbor = self.side.path("harbor");
        run_git(&harbor, &["fetch", "-q", &clone, sent]);
        run_git(folder, &["update-ref", "-d", sent]);
        there
            .keep_arrived(id, &work.base, &work.fork, &work.head, &work.start)
            .await
            .unwrap();
        let saved_at = git_output(folder, &["show", "-s", "--format=%ct", &work.start]);
        let saved_at = Duration::from_secs(saved_at.trim().parse().unwrap());
        while UNIX_EPOCH.elapsed().unwrap().as_secs() <= saved_at.as_secs() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let report = own.discard_task(id, &work.head, DiscardUncommitted::Yes);
        let kept = report.await.unwrap().kept;
        assert_ne!(kept.head, work.start);
        let commits = [kept.head, work.start.clone()];
        let saved = SavedStart {
            from_task_id: id,
            base: work.base,
            head: work.head,
            start: work.start,
        };
        let task = Self::open_as_moved(&store, &old, saved).await;
        (task, commits, kept.reference)
    }

    async fn open_as_moved(store: &Store, old: &Task, saved: SavedStart) -> TaskId {
        let writer = store.writer();
        writer
            .transition_task(old.id, TaskState::Cancelled, None)
            .await
            .unwrap();
        let moved = NewMovedTask {
            project_id: old.project_id,
            title: "Moved".to_owned(),
            brief: String::new(),
            moved: MovedHere {
                saved,
                carried_as: None,
                key: "HA-7".to_owned(),
                report: None,
                answers: Vec::new(),
            },
            files: Vec::new(),
        };
        let opened = writer.open_moved_task(moved).await;
        store.close().await;
        opened.unwrap().0.id
    }

    async fn goes_on_with_saved_commits(&mut self, task: TaskId) {
        self.copy_and_cut_the_power().await;
        self.take_over_and_clone().await;
        self.starts_on(task, "Add more.txt\nAdd hello.txt").await;
        self.here.stop().await;
    }

    async fn copy_and_cut_the_power(&mut self) {
        self.start_there_again();
        self.start_here_again().await;
        assert_eq!(self.what_is_left_out().await, Vec::<String>::new());
        self.cut_the_power();
        self.when_out_of_reach().await;
        let quiet = immediate_turn();
        let turns = json!([go_on_with_task(1), quiet, quiet]);
        let script = self.side.path("here/assistant-script.json");
        write_script(&script, "assistant", &["swe-2-1-medium", "sonnet"], &turns);
    }

    async fn starts_on(&self, task: TaskId, commits: &str) {
        one_window::seen(&self.here, |view| !view.tasks.is_empty()).await;
        let go_on = CoreCommand::SubmitText(SubmitText {
            project_id: self.project().id,
            text: "go on".to_owned(),
            attachments: Vec::new(),
        });
        self.here.request(self.id, go_on).await.unwrap();
        let worktree = self.taken_worktrees().join(task.to_string());
        crate::support::wait_for(
            || {
                worktree.join("more.txt").exists()
                    && git_output(&worktree, &["log", "--format=%s", "-2"]) == commits
            },
            "the new crewmate to start on the saved commits",
        );
    }

    async fn choose(&self, folder: &Path, leave_out: bool) -> TakenOverProject {
        let project = self.project().id;
        self.here
            .set_project_folder(self.id, project, folder, leave_out)
            .await
            .unwrap();
        self.project()
    }

    async fn start_here_again(&mut self) {
        self.here = computers_with_agents(&self.side);
        self.here.start().await.unwrap();
    }

    async fn what_is_left_out(&self) -> Vec<String> {
        match self.when_copied().await.copy {
            ComputerCopy::InSync { left_out, .. } => left_out,
            other => panic!("{other:?}"),
        }
    }

    async fn take_over_and_clone(&self) {
        self.here.take_over(self.id).await.unwrap();
        let clones = self.side.path("here/clones");
        fs::create_dir_all(&clones).unwrap();
        self.here
            .clone_project(self.id, self.project().id, &clones)
            .await
            .unwrap();
        assert_eq!(self.project().problems, Vec::<String>::new());
    }

    async fn takes_a_message(&self, text: &str) {
        one_window::seen(&self.here, |view| !view.tasks.is_empty()).await;
        let sent = self.here.send_message(MessageTo {
            computer_id: self.id,
            message: SubmitText {
                project_id: self.project().id,
                text: text.to_owned(),
                attachments: Vec::new(),
            },
        });
        assert_eq!(sent.await.unwrap(), MessageSent::Arrived);
        assert!(self.said().await.contains(&text.to_owned()));
    }

    async fn said(&self) -> Vec<String> {
        one_window::seen(&self.here, |view| !view.tasks.is_empty()).await;
        let conversation = self.here.request(self.id, CoreCommand::Conversation).await;
        let Ok(CoreAnswer::Conversation(conversation)) = conversation else {
            panic!("no conversation");
        };
        let messages = conversation.messages.into_iter();
        messages.map(|said| said.text).collect()
    }

    fn taken_hello(&self, base: &str) -> String {
        self.taken_hello_of(&self.task_with_base(base))
    }

    fn taken_hello_of(&self, task: &str) -> String {
        fs::read_to_string(self.taken_worktrees().join(task).join("hello.txt")).unwrap()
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
    computers_of(side, &core_with_agents(side))
}

pub(super) fn computers_of(side: &FarSide, core: &Core) -> Computers {
    let setup = SshSetup {
        program: "ssh".into(),
        user_config: Some(side.path("ssh/config")),
        system_config: None,
        folder: side.path("here/computers"),
        remote_access: RemoteAccess::only_from(side.path("here/policy.json")),
    };
    Computers::new(core, setup)
}

fn core_with_agents(side: &FarSide) -> Arc<Core> {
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
    let assistant = scripted("assistant", &json!([go_on_with_task(0), quiet, quiet]));
    let crewmate = scripted("crewmate", &json!([commit_more()]));
    let profiles = AgentProfiles {
        devin_assistant: assistant(AgentProfile::devin()),
        claude_assistant: assistant(AgentProfile::claude()),
        claude_program: "claude".into(),
        crew: AgentKind::ALL
            .map(|agent| crewmate(AgentProfile::for_agent(agent)))
            .to_vec(),
    };
    side.core_here(profiles)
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
    has(&fs::read(path).unwrap(), text)
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

fn refs_in(repo: &Path) -> Vec<String> {
    git_output(repo, &["for-each-ref"])
        .lines()
        .filter(|line| !line.contains("refs/crewdeck/origin/"))
        .map(str::to_owned)
        .collect()
}

fn commit_all(worktree: &Path, more: &[&str]) {
    let mut args = vec![
        "-c",
        "user.name=crewdeck-test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-q",
        "-a",
    ];
    args.extend(more);
    run_git(worktree, &args);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_between_the_pages_and_the_commits_leaves_the_earlier_copy_whole() {
    let mut two = TwoComputers::with_a_copy().await;
    let earlier = two.database_of_the_copy();
    two.here.stop().await;
    let object = two.amend_without_its_file();
    let made = Command::new("mkfifo").arg(&object).status().unwrap();
    assert!(made.success());
    two.say_there("a wish that came too late");
    two.start_here_again().await;
    let pages_arrived = || {
        files_in(&two.copy_folder()).iter().any(|file| {
            *file != earlier
                && fs::read(file).is_ok_and(|bytes| has(&bytes, "a wish that came too late"))
        })
    };
    crate::support::wait_for(pages_arrived, "the pages of the newer copy");
    std::thread::sleep(Duration::from_millis(500));
    two.cut_the_power();
    let aside = object.with_extension("aside");
    fs::rename(&object, &aside).unwrap();
    let _ = Command::new("timeout")
        .args(["5", "sh", "-c", "true > \"$0\""])
        .arg(&aside)
        .status();

    two.when_out_of_reach().await;
    assert_eq!(two.database_of_the_copy(), earlier);
    two.take_over_and_clone().await;
    assert_eq!(two.said().await, ["add hello.txt"]);
    assert_eq!(two.taken_hello("main"), "hello\n");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_cannot_be_read_keeps_its_older_commits_and_holds_nothing_else_back() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.here.stop().await;
    two.amend_without_its_file();
    let rebasing = two.side.data_dir().join("worktrees");
    let rebasing = rebasing.join(two.task_with_base("dev"));
    commit_all(&rebasing, &["-m", "More"]);
    run_git(&rebasing, &["checkout", "-q", "--detach"]);
    two.say_there("one more wish");
    two.start_here_again().await;
    let left_out = two.what_is_left_out().await;
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].starts_with("The copy has only older commits of HA-1: "),
        "{left_out:?}"
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    assert_eq!(two.said().await, ["add hello.txt", "one more wish"]);
    assert_eq!(two.taken_hello("main"), "hello\n");
    assert_eq!(two.taken_hello("dev"), EDIT);

    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let newer: Vec<_> = missed
        .iter()
        .filter(|missed| missed.text.starts_with("Newer commits"))
        .map(|missed| missed.task_key.as_deref())
        .collect();
    assert!(newer.contains(&Some("HA-1")), "{missed:?}");
    assert!(!newer.contains(&Some("HA-2")), "{missed:?}");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_task_is_named_and_a_task_on_its_old_branch_name_is_copied() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.here.stop().await;
    let harbor = two.side.path("harbor");
    let (damaged, old) = (two.task_with_base("main"), two.task_with_base("dev"));
    let branch = format!("crewdeck/work/{damaged}/task");
    fs::write(harbor.join(".git/refs/heads").join(branch), "damaged\n").unwrap();
    let before = format!("crewdeck/task/{old}");
    let now = format!("crewdeck/work/{old}/task");
    run_git(&harbor, &["branch", "-m", &now, &before]);
    let marker = format!("refs/crewdeck/tasks/{old}");
    let target = format!("refs/heads/{before}");
    run_git(&harbor, &["symbolic-ref", &marker, &target]);
    let worktree = two.side.data_dir().join("worktrees").join(&old);
    commit_all(&worktree, &["-m", "More"]);
    two.start_here_again().await;
    let left_out = two.what_is_left_out().await;
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].starts_with("The copy has only older commits of HA-1: "),
        "{left_out:?}"
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    assert_eq!(two.taken_hello_of(&damaged), "hello\n");
    assert_eq!(two.taken_hello_of(&old), EDIT);

    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let unread: Vec<_> = missed
        .iter()
        .filter(|missed| missed.text.starts_with("Commits that could not be read"))
        .map(|missed| missed.task_key.as_deref())
        .collect();
    assert_eq!(unread, [Some("HA-1")], "{missed:?}");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_starts_from_a_later_task_comes_back_with_it() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.here.stop().await;
    let harbor = two.side.path("harbor");
    let (upper, lower) = (two.task_with_base("main"), two.task_with_base("dev"));
    let pushed = format!("refs/heads/crewdeck/work/{lower}/task:refs/heads/crewdeck/task/{lower}");
    run_git(&harbor, &["push", "-q", "origin", &pushed]);
    two.put_on_top(&upper, &lower);
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    assert_eq!(two.taken_hello_of(&upper), "on top\n");
    assert_eq!(two.taken_hello_of(&lower), EDIT);
    let log = ["log", "--format=%s", "-3"];
    assert_eq!(
        git_output(&two.taken_worktrees().join(&upper), &log),
        "On top\nNot pushed\nAdd hello.txt"
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_origin_a_task_on_top_of_an_amended_one_comes_back_into_a_folder() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.here.stop().await;
    let (upper, lower) = (two.task_with_base("main"), two.task_with_base("dev"));
    let without_an_origin = |repo: &Path| run_git(repo, &["remote", "remove", "origin"]);
    without_an_origin(&two.side.path("harbor"));
    two.put_on_top(&upper, &lower);
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());
    two.here.stop().await;
    let below = two.side.data_dir().join("worktrees").join(&lower);
    commit_all(&below, &["--amend", "-m", "Amended"]);
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    let folder = two.side.path("folder");
    run_git(two.side.dir.path(), &["clone", "-q", "seed", "folder"]);
    run_git(&folder, &["branch", "dev", "origin/dev"]);
    without_an_origin(&folder);
    let project = two.project();
    two.here
        .set_project_folder(two.id, project.id, &folder, false)
        .await
        .unwrap();
    assert_eq!(two.project().problems, Vec::<String>::new());
    let last = |task: &str| {
        let worktree = two.taken_worktrees().join(task);
        git_output(&worktree, &["log", "--format=%s", "-2"])
    };
    assert_eq!(last(&lower), "Amended\nAdd hello.txt");
    assert_eq!(last(&upper), "On top\nNot pushed");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_was_started_again_starts_on_its_saved_commits_after_the_take_over() {
    let mut two = TwoComputers::with_a_copy().await;
    let task = two.discard_and_start_again().await;
    two.goes_on_with_saved_commits(task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_was_moved_there_starts_on_its_saved_commits_after_the_take_over() {
    let mut two = TwoComputers::with_a_copy().await;
    let task = two.open_a_moved_task().await;
    two.goes_on_with_saved_commits(task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_with_edits_starts_again_in_the_folder_it_was_moved_from() {
    let mut two = TwoComputers::with_a_copy().await;
    let folder = two.side.path("moved-from");
    let (task, commits, kept) = two.move_there_from(&folder).await;
    two.copy_and_cut_the_power().await;
    two.here.take_over(two.id).await.unwrap();
    let project = two.choose(&folder, false).await;
    assert_eq!(project.problems, Vec::<String>::new());
    let saved = git_output(&folder, &["log", "-1", "--format=%s", &commits[1]]);
    two.starts_on(task, &format!("Add more.txt\n{saved}")).await;
    let worktree = two.taken_worktrees().join(task.to_string());
    let hello = fs::read_to_string(worktree.join("hello.txt")).unwrap();
    assert_eq!(hello, EDIT);
    for commit in &commits {
        run_git(&folder, &["merge-base", "--is-ancestor", commit, &kept]);
    }
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crewmate_on_taken_over_work_cannot_read_the_control_file_of_this_computer() {
    let mut two = TwoComputers::with_a_copy().await;
    let control = two.side.path("here").join(crewdeck_core::CONTROL_FILE);
    fs::write(&control, "{}").unwrap();
    let control = control.display().to_string();
    let read = |path: &str| ask_for("read", &json!({"file_path":path}), "Read(~/some/root)");
    let cat = json!({"command":format!("cat {control}")});
    let turns = json!([{
        "steps":[read(&control), ask_for("execute", &cat, "Exec(cat)"), read("hello.txt")],
        "response":{"stopReason":"end_turn","usage":null}
    }]);
    let script = two.side.path("here/crewmate-script.json");
    write_script(&script, "crewmate", &["swe-2-1-medium", "sonnet"], &turns);
    two.cut_the_power();
    two.when_out_of_reach().await;

    two.take_over_and_clone().await;

    let answers = || {
        read_log_lines(&two.side.path("here/crewmate.jsonl"))
            .into_iter()
            .filter(|line| line["type"] == "permissionOutcome")
            .map(|line| line["outcome"]["optionId"].clone())
            .collect::<Vec<_>>()
    };
    crate::support::wait_for(
        || answers().len() == 3,
        "an answer without a card to each request of the crewmate",
    );
    assert_eq!(answers(), ["reject_once", "reject_once", "allow_once"]);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_waits_for_the_old_computer_goes_once_to_the_work_taken_over_from_it() {
    const WRITTEN: &str = "written after the power cut";
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    let message = SubmitText {
        project_id: two.here.others()[0].snapshot.projects[0].id,
        text: WRITTEN.to_owned(),
        attachments: Vec::new(),
    };
    let computer_id = two.id;
    let sent = two.here.send_message(MessageTo {
        computer_id,
        message,
    });
    assert_eq!(sent.await.unwrap(), MessageSent::Waits);

    two.take_over_and_clone().await;

    let mut changes = two.here.subscribe_messages();
    let arrived = async {
        while !two.here.waiting_messages().await.unwrap().is_empty() {
            changes.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, arrived).await.unwrap();
    let said = two.said().await;
    assert_eq!(said.iter().filter(|text| *text == WRITTEN).count(), 1);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_computer_still_takes_messages_for_work_that_it_took_over_itself() {
    const WRITTEN: &str = "finish this before the next start";
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    two.here.stop().await;
    let core = core_with_agents(&two.side);
    two.here = computers_of(&two.side, &core);
    two.here.start().await.unwrap();
    one_window::seen(&two.here, |view| !view.tasks.is_empty()).await;

    let took_over = CopyAsk::TookOver {
        of: core.device_id,
        name: "laptop".to_owned(),
        number: 1,
        copied_at_ms: None,
        works: Vec::new(),
    };
    let heard = core.copies.answer(DeviceId::new(), took_over).await;
    assert!(matches!(heard, Ok(CopyAnswer::Stopped { there: Some(_) })));
    let message = SubmitText {
        project_id: two.project().id,
        text: WRITTEN.to_owned(),
        attachments: Vec::new(),
    };
    let sent = two.here.send_message(MessageTo {
        computer_id: two.id,
        message,
    });
    assert_eq!(sent.await.unwrap(), MessageSent::Arrived);
    assert!(two.said().await.contains(&WRITTEN.to_owned()));
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_over_task_moves_to_this_computer_also_without_remote_access_and_not_back() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    let taken = one_window::seen(&two.here, |view| !view.tasks.is_empty()).await;
    let task = taken.snapshot.tasks[0].id;
    let worktree = two.taken_worktrees().join(task.to_string());
    two.starts_on(task, "Add more.txt\nAdd hello.txt").await;
    let head = git_output(&worktree, &["rev-parse", "HEAD"]);
    two.here.stop().await;
    let core = core_with_agents(&two.side);
    two.here = computers_of(&two.side, &core);
    two.here.start().await.unwrap();
    one_window::seen(&two.here, |view| !view.tasks.is_empty()).await;
    assert!(two.here.others()[0].taken_over);
    let folder = two.project().folder.unwrap();
    let writer = core.store.writer();
    let project = writer
        .create_project("harbor", folder.clone())
        .await
        .unwrap();

    let route = MoveRoute {
        task_id: task,
        from: Some(two.id),
        to: None,
    };
    let policy = two.side.path("here/policy.json");
    fs::write(policy, r#"{ "remoteAccess": false }"#).unwrap();
    let looked = two.here.look_at_move(&core, route).await.unwrap();
    let ComputerMoveView::Ready { preview, places } = looked else {
        panic!("already there");
    };
    assert_eq!(places[0].project_id, project.id);
    let input = MoveToComputer {
        route,
        version: Some(preview.version),
        project_id: Some(project.id),
    };
    let moved = two.here.move_to_computer(&core, input).await.unwrap();

    assert!(
        matches!(moved, ComputerMoveResult::Moved { .. }),
        "{moved:?}"
    );
    assert!(!worktree.exists());
    let folder = PathBuf::from(folder);
    let kept = Git::kept_ref(task);
    run_git(&folder, &["merge-base", "--is-ancestor", &head, &kept]);
    let arrived = core.store.reader().unwrap().all_tasks().unwrap().remove(0);
    let saved = core.store.reader().unwrap().waiting_saved_start(arrived.id);
    let saved = saved.unwrap().unwrap();
    assert_eq!(saved.head, head);
    let own = Git::new(&folder, two.side.path("here/worktrees"));
    let started = own
        .create_worktree_from_saved(arrived.id, &saved)
        .await
        .unwrap();
    let more = fs::read_to_string(started.path.join("more.txt")).unwrap();
    assert_eq!(more, "more\n");
    let running = writer.transition_task(arrived.id, TaskState::Running, None);
    running.await.unwrap();
    let back = MoveRoute {
        task_id: arrived.id,
        from: None,
        to: Some(two.id),
    };
    let refused = two.here.look_at_move(&core, back).await.unwrap_err();
    assert!(
        refused
            .message
            .contains("is work that this computer took over"),
        "{refused:?}"
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_left_without_its_commits_cannot_start_again_and_can_be_cancelled() {
    let mut two = TwoComputers::with_a_copy().await;
    two.here.stop().await;
    let worktrees = two.side.data_dir().join("worktrees");
    let worktree = worktrees.join(two.task_with_base("main"));
    run_git(&worktree, &["add", "--force", ".env"]);
    commit_all(&worktree, &["-m", "With a key"]);
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await.len(), 1);
    two.cut_the_power();
    two.when_out_of_reach().await;
    let mut spawn_and_cancel = go_on_with_task(0);
    let steps = spawn_and_cancel["steps"].as_array_mut().unwrap();
    steps.push(json!({"type":"mcpCall","tool":"settle_task","arguments":{
        "taskId":"{{state.tasks.0.task.id}}","outcome":"cancelled","reason":"its commits are gone"
    }}));
    let quiet = immediate_turn();
    let turns = json!([spawn_and_cancel, quiet, quiet]);
    let script = two.side.path("here/assistant-script.json");
    write_script(&script, "assistant", &["swe-2-1-medium", "sonnet"], &turns);

    two.here.take_over(two.id).await.unwrap();
    run_git(
        two.side.dir.path(),
        &["clone", "-q", "origin.git", "folder"],
    );
    let folder = two.side.path("folder");
    let refused = two.choose(&folder, false).await;
    assert_eq!((refused.folder, refused.problems.len()), (None, 1));
    let accepted = two.choose(&folder, true).await;
    assert!(accepted.folder.is_some() && accepted.problems.is_empty());

    one_window::seen(&two.here, |view| {
        let mut tasks = view.tasks.iter();
        tasks.any(|task| task.state == TaskState::Cancelled)
    })
    .await;
    let log = read_log_lines(&two.side.path("here/assistant.jsonl"));
    let answer = log
        .iter()
        .find(|line| line["type"] == "mcpResult" && line["tool"] == "spawn_crewmate")
        .unwrap();
    assert_eq!(answer["result"]["isError"], true);
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("cannot start again here"), "{text}");
    let prompts = received_prompts(&log).join("\n");
    assert!(prompts.contains("cannot start again here"), "{prompts}");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_commits_that_are_gone_are_named_everywhere() {
    let mut two = TwoComputers::with_a_copy().await;
    two.open_a_moved_task().await;
    let harbor = two.side.path("harbor");
    let list = ["for-each-ref", "--format=%(refname)", "refs/crewdeck/kept"];
    let kept = git_output(&harbor, &list);
    run_git(&harbor, &["update-ref", "-d", &kept]);
    two.start_there_again();
    two.start_here_again().await;
    let left_out = two.what_is_left_out().await;
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].starts_with("The commits of HA-2 are not in the copy: "),
        "{left_out:?}"
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    let origin = two.side.path("origin.git").display().to_string();
    run_git(two.side.dir.path(), &["clone", "-q", &origin, "folder"]);
    let folder = two.side.path("folder");
    two.here
        .set_project_folder(two.id, two.project().id, &folder, false)
        .await
        .unwrap();
    let problems = two.project().problems;
    assert_eq!(problems, ["HA-2: its commits are not in the copy"]);

    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let unread = missed.iter().any(|missed| {
        missed.task_key.as_deref() == Some("HA-2")
            && missed.text.starts_with("Commits that could not be read")
    });
    assert!(unread, "{missed:?}");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_old_computer_names_a_task_whose_commits_hold_a_secret_file() {
    let mut two = TwoComputers::with_a_copy().await;
    two.here.stop().await;
    let worktrees = two.side.data_dir().join("worktrees");
    let worktree = worktrees.join(two.task_with_base("main"));
    run_git(&worktree, &["add", "--force", ".env"]);
    commit_all(&worktree, &["-m", "With a key"]);
    two.start_here_again().await;
    let left_out = two.what_is_left_out().await;
    assert!(
        left_out.len() == 1 && left_out[0].ends_with("because they hold .env"),
        "{left_out:?}"
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let newer = missed.iter().any(|missed| {
        missed.task_key.as_deref() == Some("HA-1") && missed.text.starts_with("Newer commits")
    });
    assert!(newer, "{missed:?}");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_the_old_computer_took_over_itself_is_named_on_both_computers() {
    let mut two = TwoComputers::with_a_copy().await;
    let (store, _, _) = two.while_it_is_off().await;
    let name = "mac-mini".to_owned();
    let writer = store.writer();
    let computer = writer.add_computer(name.clone(), name.clone());
    let id = computer.await.unwrap().id;
    writer.keep_copy_of(id).await.unwrap();
    writer.record_take_over(id, 1, name).await.unwrap();
    store.close().await;
    two.start_there_again();
    two.start_here_again().await;
    assert_eq!(
        two.what_is_left_out().await,
        ["The work of mac-mini (taken over) is not in the copy"]
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let named = "The work of mac-mini (taken over) was not in the copy.";
    assert!(
        missed.iter().any(|missed| missed.text.starts_with(named)),
        "{missed:?}"
    );
    let listed = run_cli(&two.side.data_dir(), &["copies", "list"]);
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(listed.contains(&format!("  work  {named}")), "{listed}");
    let closed = "The work of mac-mini (taken over) can no longer be finished in crewdeck here, and its files stay in the folder taken-over";
    assert!(listed.contains(closed), "{listed}");
    assert!(!listed.contains("Finish the work"), "{listed}");
    let core = two.core.as_ref().unwrap();
    crate::support::wait_for(
        || core.stdout().contains(closed),
        "the old crewdeck to say that the earlier work cannot be finished there",
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_the_old_computer_still_held_is_named_here_and_sent_nowhere() {
    const HELD: &str = "Still waited for studio: fix ticket 4312";
    let mut two = TwoComputers::with_a_copy().await;
    let (store, _, task) = two.while_it_is_off().await;
    let writer = store.writer();
    let studio = writer.add_computer("studio".to_owned(), "studio".to_owned());
    let studio = studio.await.unwrap().id;
    let text = "fix ticket 4312".to_owned();
    writer
        .keep_waiting_message(
            crewdeck_types::RequestId::new(),
            studio,
            task.project_id,
            text.clone(),
            Vec::new(),
        )
        .await
        .unwrap();
    store.close().await;
    two.start_there_again();
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    assert_eq!(two.held_messages(), [HELD]);
    assert!(two.here.waiting_messages().await.unwrap().is_empty());
    assert!(!two.said().await.contains(&text));

    two.here.stop().await;
    two.start_here_again().await;
    assert_eq!(two.held_messages(), [HELD]);

    two.start_there_again();
    let missed = two.when_told().await.unwrap().missed;
    let named = missed.iter().filter(|missed| missed.text == HELD).count();
    assert_eq!(named, 1, "{missed:?}");
    assert_eq!(two.held_messages(), Vec::<String>::new());
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resting_task_arrives_whole_after_its_target_branch_was_rewritten_on_origin() {
    let mut two = TwoComputers::with_a_copy().await;
    let harbor = two.side.path("harbor");
    let origin = two.side.path("origin.git");
    let task = two.task_with_base("main");
    let worktree = two.side.data_dir().join("worktrees").join(&task);
    let (store, _, _) = two.while_it_is_off().await;
    store.close().await;
    let start = git_output(&origin, &["rev-parse", "main"]);
    fs::write(harbor.join("old.txt"), "old\n").unwrap();
    run_git(&harbor, &["add", "old.txt"]);
    commit_all(&harbor, &["-m", "Old work on main"]);
    run_git(&harbor, &["push", "-q", "origin", "main"]);
    run_git(&worktree, &["checkout", "-q", "--", "hello.txt"]);
    let rebase = [
        "-c",
        "user.name=crewdeck-test",
        "-c",
        "user.email=test@example.invalid",
        "rebase",
        "-q",
        "main",
    ];
    run_git(&worktree, &rebase);
    two.start_there_again();
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());
    let bundles = |two: &TwoComputers| {
        let files = files_in(&two.copy_folder()).into_iter();
        let bundles = files.filter(|file| file.extension().is_some_and(|end| end == "bundle"));
        bundles.collect::<Vec<_>>()
    };
    let before = bundles(&two);
    assert_eq!(before.len(), 1);

    run_git(&origin, &["update-ref", "refs/heads/main", &start]);
    run_git(&origin, &["gc", "-q", "--prune=now"]);
    two.cut_the_power();
    two.start_there_again();
    two.here.check_again(two.id).unwrap();
    crate::support::wait_for(
        || {
            let now = bundles(&two);
            now.len() == 1 && now != before
        },
        "the copy to follow the rewritten target branch",
    );
    two.when_copied().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    let taken = two.taken_worktrees().join(&task);
    assert_eq!(
        git_output(&taken, &["log", "--format=%s", "-2"]),
        "Add hello.txt\nOld work on main"
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_whose_target_branch_was_rewritten_after_the_copy_is_named_by_the_old_computer() {
    let mut two = TwoComputers::with_a_resting_task_that_arrived().await;
    let other = two.side.path("other");
    init_repo(&other);
    commit_all(&other, &["--amend", "-m", "Another beginning"]);
    let origin = two.side.path("origin.git").display().to_string();
    let rewrite = ["push", "-q", "--force", &origin, "main", "main:dev"];
    run_git(&other, &rewrite);
    assert_eq!(two.named_for_the_resting_task().await, [MAY_MISS]);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resting_task_is_named_when_the_old_computer_cannot_fetch_from_origin() {
    let mut two = TwoComputers::with_a_resting_task_that_arrived().await;
    fs::rename(two.side.path("origin.git"), two.side.path("gone.git")).unwrap();
    assert_eq!(two.named_for_the_resting_task().await, [MAY_MISS]);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resting_task_that_arrived_is_not_named_when_its_commits_were_landed_on_origin() {
    let mut two = TwoComputers::with_a_resting_task_that_arrived().await;
    let worktrees = two.side.data_dir().join("worktrees");
    let worktree = worktrees.join(two.task_with_base("main"));
    let origin = two.side.path("origin.git").display().to_string();
    run_git(&worktree, &["push", "-q", &origin, "HEAD:refs/heads/main"]);
    assert_eq!(two.named_for_the_resting_task().await, Vec::<String>::new());
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resting_task_that_arrived_is_not_named_while_origin_is_the_same() {
    let mut two = TwoComputers::with_a_resting_task_that_arrived().await;
    assert_eq!(two.named_for_the_resting_task().await, Vec::<String>::new());
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_committed_any_more_once_the_list_of_the_old_computer_is_made() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();

    let busy = "while :; do echo more >> busy.txt; git add busy.txt; git -c user.name=crewdeck-test -c user.email=test@example.invalid commit -q -m Busy; sleep 0.05; done";
    let crew = json!([{
        "steps":[{"type":"run","program":"sh","args":["-c", busy]}],
        "response":{"stopReason":"end_turn","usage":null}
    }]);
    let steer = json!({
        "steps":[
            {"type":"mcpCall","tool":"read_state","arguments":{},"saveAs":"state"},
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{state.tasks.0.task.id}}","text":"go on"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let quiet = immediate_turn();
    let models = ["swe-2-1-medium", "sonnet"];
    let core = two.side.path("core");
    let crew_script = core.join("crew-script.json");
    write_script(&crew_script, "crew-session", &models, &crew);
    let script = core.join("assistant-script.json");
    let turns = json!([steer, quiet, quiet]);
    write_script(&script, "assistant-session", &models, &turns);
    two.side
        .change_settings("UPDATE app_settings SET let_computers_in = 0");
    two.start_there_again();
    two.say_there("go on");

    let harbor = two.side.path("harbor");
    let task = two.task_with_base("main");
    let branch = format!("refs/heads/crewdeck/work/{task}/task");
    let commits = || -> usize {
        let count = git_output(&harbor, &["rev-list", "--count", &branch]);
        count.trim().parse().unwrap()
    };
    let before = commits();
    crate::support::wait_for(
        || commits() > before + 3,
        "the crewmate there to commit again and again",
    );
    two.side.let_computers_in("on");

    let missed = two.when_told().await.unwrap().missed;
    let at_the_list = commits();
    assert!(
        missed
            .iter()
            .any(|missed| missed.text.starts_with("Newer commits")),
        "{missed:?}"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(commits(), at_the_list);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_stopped_in_the_middle_of_a_rebase_is_named_after_the_take_over() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    let harbor = two.side.path("harbor");
    let worktrees = two.side.data_dir().join("worktrees");
    let worktree = worktrees.join(two.task_with_base("main"));
    fs::write(harbor.join("hello.txt"), "of main\n").unwrap();
    run_git(&harbor, &["add", "hello.txt"]);
    commit_all(&harbor, &["-m", "On main"]);
    run_git(&worktree, &["checkout", "-q", "--", "hello.txt"]);
    let rebase = Command::new("git")
        .current_dir(&worktree)
        .args(["-c", "user.name=crewdeck-test"])
        .args(["-c", "user.email=test@example.invalid", "rebase", "main"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    let conflict = fs::read_to_string(worktree.join("hello.txt")).unwrap();
    assert!(conflict.contains("<<<<<<<"), "{conflict}");

    two.names_the_unchecked_folder().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_of_a_task_whose_base_branch_is_gone_are_named_after_the_take_over() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    let harbor = two.side.path("harbor");
    run_git(&harbor, &["checkout", "-q", "--detach"]);
    run_git(&harbor, &["branch", "-q", "-D", "main"]);

    two.names_the_unchecked_folder().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_on_top_of_a_finished_one_is_refused_unless_the_folder_has_its_base() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    let (upper, lower) = (two.task_with_base("main"), two.task_with_base("dev"));
    let (store, git, _) = two.while_it_is_off().await;
    two.put_on_top(&upper, &lower);
    let finished: TaskId = lower.parse().unwrap();
    let worktree = git.open_worktree(finished).await.unwrap();
    let head = git.inspect(&worktree).await.unwrap().head;
    git.discard_task(finished, &head, DiscardUncommitted::Yes)
        .await
        .unwrap();
    store
        .writer()
        .transition_task(finished, TaskState::Cancelled, None)
        .await
        .unwrap();
    store.close().await;
    two.start_there_again();
    two.start_here_again().await;
    assert_eq!(two.what_is_left_out().await, Vec::<String>::new());

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    run_git(
        two.side.dir.path(),
        &["clone", "-q", "origin.git", "folder"],
    );
    let folder = two.side.path("folder");
    let refused = two.choose(&folder, false).await;
    assert_eq!(refused.folder, None);
    assert_eq!(
        refused.problems,
        [
            "HA-1: it was based on another task that is already finished, so its commits cannot be brought back here; to start it again, create a new task with the same brief from the main branch and cancel this one"
        ]
    );

    let base = format!("crewdeck/task/{lower}");
    run_git(&folder, &["branch", &base, "origin/dev"]);
    let accepted = two.choose(&folder, false).await;
    assert_eq!(accepted.problems, Vec::<String>::new());
    assert!(accepted.folder.is_some());
    assert_eq!(two.taken_hello_of(&upper), "on top\n");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_that_is_not_there_leaves_its_earlier_commits_in_the_copy() {
    let mut two = TwoComputers::with_a_copy().await;
    two.here.stop().await;
    let task = two.task_with_base("main");
    fs::rename(two.side.path("harbor"), two.side.path("unplugged")).unwrap();
    two.start_here_again().await;
    let left_out = two.what_is_left_out().await;
    assert_eq!(left_out.len(), 1, "{left_out:?}");
    assert!(
        left_out[0].starts_with("The newest commits of harbor are not in the copy: "),
        "{left_out:?}"
    );
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.take_over_and_clone().await;
    let hello = two.taken_worktrees().join(task).join("hello.txt");
    assert_eq!(fs::read_to_string(hello).unwrap(), "hello\n");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_not_accepted_keeps_nothing_and_the_right_one_gets_all_commits() {
    let mut two = TwoComputers::with_a_copy_of(2, start_two_crewmates).await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    let clone = |from: &str, name: &str, more: &[&str]| {
        let origin = two.side.path(from).display().to_string();
        let mut args = vec!["clone", "-q"];
        args.extend(more);
        args.extend([origin.as_str(), name]);
        run_git(two.side.dir.path(), &args);
        two.side.path(name)
    };
    let only_main = ["--single-branch", "--branch", "main"];
    clone(
        "origin.git",
        "fork.git",
        &["--bare", "--single-branch", "--branch", "main"],
    );
    let without_dev = clone("fork.git", "without-dev", &[]);
    let in_use = clone("origin.git", "in-use", &[]);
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

    let right = clone("origin.git", "right", &only_main);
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
    let listed = run_cli(&two.side.data_dir(), &["copies", "list"]);
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(listed.contains("took over the work"), "{listed}");
    assert!(!listed.contains("The work of"), "{listed}");

    two.cut_the_power();
    two.start_there_again();
    let tasks = run_cli(&two.side.data_dir(), &["tasks", "--json"]);
    assert_eq!(String::from_utf8_lossy(&tasks.stdout).trim(), "[]");
    assert!(two.side.data_dir().join("set-aside/1/crewdeck.db").exists());
    two.until_the_commits_are_there(1);
    assert_eq!(two.here.suggestions().await.unwrap(), ["box", "far"]);
    add(&two.here, "box").await;
    let again = two.here.list().remove(1);
    assert_eq!(
        (again.name.as_str(), again.address.as_str()),
        ("box", "box")
    );
    two.here.remove(again.id).await.unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn a_crewdeck_that_still_runs_is_not_taken_over_and_the_row_says_why_it_was_not_told() {
    let mut two = TwoComputers::with_a_copy().await;
    two.side.let_computers_in("off");
    two.when_still_running().await;
    let refused = two.here.take_over(two.id).await.unwrap_err().message;
    assert!(
        refused.contains("still runs on box")
            && refused.contains("turn on Let my other computers in"),
        "{refused}"
    );

    two.here.stop().await;
    two.side.let_computers_in("on");
    let cli = two.side.path("bin/crewdeck-cli");
    let fitting = fs::read(&cli).unwrap();
    two.side.says_an_older_connection_version();
    two.start_here_again().await;
    two.when_still_running().await;
    let refused = two.here.take_over(two.id).await.unwrap_err().message;
    assert!(
        refused.contains("still runs on box") && refused.contains("Update crewdeck on box."),
        "{refused}"
    );

    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    two.when_not_told_because("crewdeck is not running on box")
        .await;
    two.start_there_again();
    two.when_not_told_because("cannot talk to each other").await;
    fs::write(&cli, fitting).unwrap();
    assert_eq!(two.when_told().await.unwrap().number, 1);
    let copy = two.here.list().remove(0).copy;
    assert!(
        matches!(
            copy,
            ComputerCopy::TakenOver {
                not_told_because: None,
                ..
            }
        ),
        "{copy:?}"
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn taken_over_work_that_cannot_be_opened_stays_until_a_start_opens_it() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    two.here.take_over(two.id).await.unwrap();
    assert_eq!(two.project().open_tasks, 1);
    two.here.stop().await;
    let taken = two.side.path("here/taken-over").join(two.id.to_string());
    let list: Value = serde_json::from_slice(&fs::read(taken.join("copy.json")).unwrap()).unwrap();
    let database = taken.join(format!("{}.db", list["copy"].as_str().unwrap()));
    let whole = fs::read(&database).unwrap();
    let damaged = b"this is not a database".repeat(100);
    fs::write(&database, &damaged).unwrap();

    two.start_here_again().await;
    let rows = || {
        let store = Store::open(two.side.path("here/crewdeck.db")).unwrap();
        let reader = store.reader().unwrap();
        (reader.computers().unwrap(), reader.kept_copies().unwrap())
    };
    let files = || {
        let mut files = files_in(&taken);
        files.sort();
        files
    };
    let (shown, saved, kept) = (two.here.list(), rows(), files());
    let refused = [
        two.here.remove(two.id).await.err(),
        two.here.set_copy(two.id, true).await.err(),
        two.here.set_copy(two.id, false).await.err(),
        two.here.check_again(two.id).err(),
    ];
    for error in refused {
        let message = error.unwrap().message;
        assert!(
            message.contains("start crewdeck again to try once more"),
            "{message}"
        );
    }
    let ComputerCopy::TakenOver {
        not_opened_because: Some(why),
        ..
    } = &shown[0].copy
    else {
        panic!("{shown:?}");
    };
    assert!(why.contains("could not be opened"), "{why}");
    assert_eq!(two.here.list(), shown);
    assert_eq!((rows(), files()), (saved, kept));
    assert_eq!(fs::read(&database).unwrap(), damaged);
    two.here.stop().await;

    fs::write(&database, whole).unwrap();
    two.start_here_again().await;
    assert_eq!(two.project().open_tasks, 1);
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_stops_answering_after_a_version_difference_can_be_taken_over() {
    let mut two = TwoComputers::with_a_copy().await;
    two.here.stop().await;
    two.side.says_an_older_connection_version();
    two.start_here_again().await;
    two.when_still_running().await;
    assert!(two.here.take_over(two.id).await.is_err());

    two.side.server.kill().unwrap();
    two.side.server.wait().unwrap();
    two.when_out_of_reach().await;
    let taken = two.here.take_over(two.id).await.unwrap();
    assert_eq!(taken[0].name, "box (taken over)");
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_reason_on_a_taken_over_row_points_to_nothing_that_the_row_does_not_show() {
    let mut two = TwoComputers::with_a_copy().await;
    two.cut_the_power();
    two.when_out_of_reach().await;
    let config = two.side.path("ssh/config");
    let accepts = fs::read_to_string(&config).unwrap();
    fs::write(&config, accepts.replace("accept-new", "yes")).unwrap();
    let known = two.side.path("known");
    let key = fs::read(&known).unwrap();
    fs::remove_file(&known).unwrap();

    two.here.take_over(two.id).await.unwrap();
    let reason = two
        .when_not_told_because("does not know the host key")
        .await;
    assert!(reason.ends_with("The command is: ssh box"), "{reason}");
    assert!(!reason.contains("try again here"), "{reason}");

    two.start_there_again();
    two.side.runs_a_newer_connection_version();
    fs::write(&known, key).unwrap();
    let reason = two.when_not_told_because("cannot talk to each other").await;
    assert!(
        reason.ends_with("Update crewdeck on this computer, under Settings > General."),
        "{reason}"
    );
    let on_an_ordinary_row = problem(&two.here, "box").await.message;
    assert!(
        on_an_ordinary_row.ends_with("Then crewdeck shows here how to update crewdeck-cli on box."),
        "{on_an_ordinary_row}"
    );
    two.here.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_stops_the_copy_and_the_take_over_but_not_the_work_that_was_taken_over() {
    const OFF: &str = r#"{ "remoteAccess": false }"#;
    let mut two = TwoComputers::with_a_copy().await;
    let policy = two.side.path("here/policy.json");
    fs::write(&policy, OFF).unwrap();
    two.when(|computer| matches!(computer.copy, ComputerCopy::From { .. }))
        .await;
    let stopped_at = fs::read(two.copy_folder().join("copy.json")).unwrap();
    two.say_there("one more wish");
    two.cut_the_power();
    let refused = two.here.take_over(two.id).await.unwrap_err().message;
    assert!(
        refused.starts_with("remote access is turned off on this computer by "),
        "{refused}"
    );
    let now = fs::read(two.copy_folder().join("copy.json")).unwrap();
    assert!(now == stopped_at, "the copy went on");

    fs::remove_file(&policy).unwrap();
    two.when(|computer| {
        matches!(&computer.connection, ComputerConnection::NotConnected { problem, .. } if problem.message.contains("not running"))
    })
    .await;
    two.take_over_and_clone().await;
    fs::write(&policy, OFF).unwrap();
    two.start_there_again();
    two.when_not_told_because("remote access is turned off on this computer by ")
        .await;
    two.takes_a_message("go on without the other computer")
        .await;

    fs::remove_file(&policy).unwrap();
    assert_eq!(two.when_told().await.unwrap().number, 1);
    two.here.stop().await;
}

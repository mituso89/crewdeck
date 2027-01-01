#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;

use crewdeck_core::{AgentProfiles, Core, CoreParts, Host, MemorySecretStore};
use crewdeck_types::{
    CommandError, ComputerId, ComputerMoveResult, ComputerMoveView, MoveRoute, MoveToComputer,
    NotificationProblem, TaskEventKind, TaskId, TaskRecord, TaskState, moved_here, unsettled_move,
};

use super::*;
use crate::support::{git_output, init_repo, run_git, start_core, wait_for};

struct NoWindow;

impl Host for NoWindow {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

struct Lab {
    near: FarSide,
    far: FarSide,
    _near_core: CoreRun,
    _far_core: CoreRun,
    computers: Computers,
    here: Core,
    near_id: ComputerId,
    far_id: ComputerId,
    task: TaskId,
}

fn creates_a_task() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt","brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}","prompt":"create hello.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn goes_on_with_the_task() -> Value {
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

fn commits_and_leaves_a_draft() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
            {"type":"run","program":"git","args":["add","hello.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test","-c","user.email=test@example.invalid",
                "commit","-m","Add hello.txt"
            ]},
            {"type":"writeFile","path":"draft.txt","contents":"half\n"},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed hello.txt"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

impl FarSide {
    fn start_with_agents(&self, assistant: &Value, crew: &Value) -> CoreRun {
        fs::create_dir_all(self.path("core")).unwrap();
        let core = start_core(&self.path("core"), &self.data_dir(), assistant, crew);
        wait_for_ready(&core);
        self.let_computers_in("on");
        core
    }

    fn cli(&self, args: &[&str]) -> String {
        let output = run_cli(&self.data_dir(), args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn clones(&self, remote: &Path) {
        let remote = remote.display().to_string();
        run_git(self.dir.path(), &["clone", "-q", &remote, "harbor"]);
    }

    fn harbor(&self) -> String {
        self.path("harbor").display().to_string()
    }

    fn record(&self, task: TaskId) -> TaskRecord {
        let store = self.data_dir().join(crewdeck_core::DB_FILE);
        let reader = crewdeck_store::Reader::open(store).unwrap();
        reader.task_record(task).unwrap().unwrap()
    }

    fn tasks(&self) -> Vec<TaskId> {
        let store = self.data_dir().join(crewdeck_core::DB_FILE);
        let reader = crewdeck_store::Reader::open(store).unwrap();
        let tasks = reader.all_tasks().unwrap();
        tasks.into_iter().map(|task| task.id).collect()
    }

    fn loses_every(&self, answer: &str) {
        let text = format!(
            "#!/bin/sh\n'{}' \"$@\" | {{ sed -u '/\"kind\":\"{answer}\"/Q'; kill $$; }}\n",
            env!("CARGO_BIN_EXE_crewdeck-cli")
        );
        fs::write(self.path("bin/crewdeck-cli"), text).unwrap();
    }

    fn answers_again(&self) {
        let text = format!(
            "#!/bin/sh\nexec '{}' \"$@\"\n",
            env!("CARGO_BIN_EXE_crewdeck-cli")
        );
        fs::write(self.path("bin/crewdeck-cli"), text).unwrap();
    }

    fn work_of(&self, task: TaskId) -> PathBuf {
        self.data_dir().join("worktrees").join(task.to_string())
    }
}

fn same_address(config: &str, name: &str) -> String {
    let start = config.find("Host box\n").unwrap();
    let end = config.find("Host far\n").unwrap();
    config[start..end].replace("Host box", &format!("Host {name}"))
}

impl Lab {
    async fn open() -> Self {
        Self::with_answers_lost(None, None).await
    }

    async fn with_answers_lost(near_loses: Option<&str>, far_loses: Option<&str>) -> Self {
        let near = FarSide::start();
        let far = FarSide::start();
        for (side, lost) in [(&near, near_loses), (&far, far_loses)] {
            if let Some(answer) = lost {
                side.loses_every(answer);
            }
        }
        init_repo(&near.path("seed"));
        run_git(
            near.dir.path(),
            &["clone", "-q", "--bare", "seed", "harbor.git"],
        );
        for side in [&near, &far] {
            side.clones(&near.path("harbor.git"));
        }
        let near_core = near.start_with_agents(
            &json!([creates_a_task(), immediate_turn(), immediate_turn()]),
            &json!([commits_and_leaves_a_draft(), immediate_turn()]),
        );
        let far_core = far.start_with_agents(
            &json!([goes_on_with_the_task(), immediate_turn(), immediate_turn()]),
            &json!([immediate_turn(), immediate_turn()]),
        );
        for side in [&near, &far] {
            side.cli(&["care", "quick", "--project", &side.harbor()]);
        }
        near.cli(&["say", "add hello.txt", "--project", &near.harbor()]);
        wait_for(
            || {
                near.tasks().first().is_some_and(|task| {
                    let task = near.record(*task);
                    serde_json::to_string(&task.messages)
                        .unwrap()
                        .contains("committed hello.txt")
                })
            },
            "the report of the crewmate",
        );
        let task = near.tasks()[0];

        let config = fs::read_to_string(far.path("ssh/config")).unwrap();
        let mut both = fs::read_to_string(near.path("ssh/config")).unwrap();
        both.push_str(&same_address(&config, "mac-mini"));
        fs::write(near.path("ssh/config"), both).unwrap();
        let computers = near.computers();
        add(&computers, "box").await;
        add(&computers, "mac-mini").await;
        let id_of = |name: &str| {
            let list = computers.list();
            list.iter().find(|one| one.name == name).unwrap().id
        };
        let (near_id, far_id) = (id_of("box"), id_of("mac-mini"));
        let data = near.path("window");
        fs::create_dir_all(&data).unwrap();
        let here = Core::new(CoreParts {
            store: Arc::new(Store::open(data.join("crewdeck.db")).unwrap()),
            check_root: data.clone(),
            data_dir: data,
            secrets: Arc::new(MemorySecretStore::default()),
            service_secrets: Arc::new(MemorySecretStore::default()),
            profiles: AgentProfiles::default(),
            check_profiles: HashMap::new(),
            inside_wsl: false,
            host: Arc::new(NoWindow),
        });
        let lab = Self {
            near,
            far,
            _near_core: near_core,
            _far_core: far_core,
            computers,
            here,
            near_id,
            far_id,
            task,
        };
        lab.both_in_reach().await;
        lab
    }

    async fn both_in_reach(&self) {
        let mut changes = self.computers.subscribe_views();
        let found = async {
            loop {
                let others = self.computers.others();
                if others.len() == 2 && others.iter().all(|other| other.reachable) {
                    return;
                }
                changes.changed().await.unwrap();
            }
        };
        tokio::time::timeout(WAIT, found).await.unwrap();
    }

    fn route(&self, from: Option<ComputerId>, to: Option<ComputerId>) -> MoveRoute {
        MoveRoute {
            task_id: self.task,
            from,
            to,
        }
    }

    async fn look(&self, route: MoveRoute) -> Result<ComputerMoveView, CommandError> {
        self.computers.look_at_move(&self.here, route).await
    }

    async fn press(&self, route: MoveRoute) -> Result<ComputerMoveResult, CommandError> {
        let ComputerMoveView::Ready { preview, places } = self.look(route).await.unwrap() else {
            panic!("already there");
        };
        let input = MoveToComputer {
            route,
            version: Some(preview.version),
            project_id: Some(places[0].project_id),
        };
        self.computers.move_to_computer(&self.here, input).await
    }

    async fn finish(&self, route: MoveRoute) -> Result<ComputerMoveResult, CommandError> {
        let input = MoveToComputer {
            route,
            version: None,
            project_id: None,
        };
        self.computers.move_to_computer(&self.here, input).await
    }

    async fn reconnect(&self) {
        for side in [&self.near, &self.far] {
            side.answers_again();
        }
        for id in [self.near_id, self.far_id] {
            self.computers.check_again(id).unwrap();
        }
        self.both_in_reach().await;
    }

    fn assert_moved(&self) {
        let left = self.near.record(self.task);
        assert_eq!(left.task.state, TaskState::Done);
        let gone = left
            .events
            .iter()
            .filter(|event| matches!(&event.kind, TaskEventKind::MovedAway { computer: Some(name), .. } if name == "mac-mini"));
        assert_eq!(gone.count(), 1);
        assert!(!self.near.work_of(self.task).exists());
        let there = self.far.tasks();
        assert_eq!(there.len(), 1);
        assert_ne!(there[0], self.task);
        for side in [&self.near, &self.far] {
            assert!(!side.data_dir().join("moving").exists());
            let refs = git_output(
                &side.path("harbor"),
                &["for-each-ref", "refs/crewdeck/carried"],
            );
            assert_eq!(refs, "");
        }
    }

    fn is_locked(&self) -> bool {
        unsettled_move(&self.near.record(self.task).events).is_some()
    }
}

fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()[3]
    })
    .take(length)
    .collect()
}

fn message<T: std::fmt::Debug>(result: Result<T, CommandError>) -> String {
    result.unwrap_err().message
}

#[tokio::test(flavor = "multi_thread")]
async fn a_started_task_goes_on_at_another_computer_from_the_same_commits() {
    let lab = Lab::open().await;
    let route = lab.route(Some(lab.near_id), Some(lab.far_id));
    let head = git_output(&lab.near.work_of(lab.task), &["rev-parse", "HEAD"]);
    let larger_than_two_parts = noise(5 * 1024 * 1024 / 2);
    fs::write(
        lab.near.work_of(lab.task).join("large.bin"),
        &larger_than_two_parts,
    )
    .unwrap();

    let ComputerMoveView::Ready { preview, places } = lab.look(route).await.unwrap() else {
        panic!("already there");
    };
    assert_eq!(preview.github, None);
    assert_eq!(preview.commits, ["Add hello.txt"]);
    assert!(preview.unfinished);
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].path, lab.far.harbor());
    assert!(!lab.is_locked());

    let moved = lab.press(route).await.unwrap();

    let ComputerMoveResult::Moved { computer, key } = moved else {
        panic!("{moved:?}");
    };
    assert_eq!((computer.as_str(), key.as_str()), ("mac-mini", "HA-1"));
    lab.assert_moved();
    let opened = lab.far.tasks()[0];
    let crew_log = lab.far.path("core/crew.jsonl");
    let prompts = || crate::support::received_prompts(&crate::support::read_log_lines(&crew_log));
    wait_for(|| !prompts().is_empty(), "the crewmate on the mac-mini");
    let brief = prompts().remove(0);
    for part in [
        "moved here",
        "committed hello.txt",
        "add hello.txt to the repository",
    ] {
        assert!(brief.contains(part), "{part}: {brief}");
    }
    let work = lab.far.work_of(opened);
    assert_eq!(git_output(&work, &["rev-parse", "HEAD^"]), head);
    for (name, content) in [("hello.txt", "hello\n"), ("draft.txt", "half\n")] {
        assert_eq!(fs::read_to_string(work.join(name)).unwrap(), content);
    }
    assert!(fs::read(work.join("large.bin")).unwrap() == larger_than_two_parts);
    let arrived = lab.far.record(opened);
    assert_eq!(moved_here(&arrived.events).unwrap().key, "HA-1");
    let origin = git_output(&lab.near.path("harbor.git"), &["for-each-ref"]);
    assert_eq!(origin.lines().count(), 1, "{origin}");
    assert!(origin.contains("refs/heads/main"), "{origin}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_of_another_computer_can_move_to_this_one() {
    let lab = Lab::open().await;
    let mine = lab.near.path("mine");
    let remote = lab.near.path("harbor.git").display().to_string();
    run_git(lab.near.dir.path(), &["clone", "-q", &remote, "mine"]);
    let route = lab.route(Some(lab.near_id), None);
    let ComputerMoveView::Ready { places, .. } = lab.look(route).await.unwrap() else {
        panic!("already there");
    };
    assert_eq!(places, []);
    let project = lab
        .here
        .store
        .writer()
        .create_project("harbor", mine.display().to_string())
        .await
        .unwrap();

    let moved = lab.press(route).await.unwrap();

    assert!(matches!(
        &moved,
        ComputerMoveResult::Moved { computer, .. } if computer == "this computer"
    ));
    let tasks = lab.here.store.reader().unwrap().all_tasks().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].project_id, project.id);
    assert_eq!(lab.near.record(lab.task).task.state, TaskState::Done);

    let same = lab.look(lab.route(None, None)).await;
    assert!(same.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_about_the_opening_never_leaves_two_owners() {
    let lab = Lab::with_answers_lost(None, Some("opened")).await;
    let route = lab.route(Some(lab.near_id), Some(lab.far_id));

    let said = message(lab.press(route).await);

    assert!(
        said.contains("could not find out whether mac-mini opened"),
        "{said}"
    );
    assert!(lab.is_locked());
    assert_eq!(lab.far.tasks().len(), 1);
    lab.reconnect().await;
    let view = lab.look(route).await.unwrap();
    assert!(matches!(
        &view,
        ComputerMoveView::Opened { computer, key } if computer == "mac-mini" && key == "HA-1"
    ));

    let moved = lab.finish(route).await.unwrap();

    assert!(matches!(moved, ComputerMoveResult::Moved { .. }));
    lab.assert_moved();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_lost_while_sending_unlocks_the_task_and_it_can_move_again() {
    let lab = Lab::with_answers_lost(None, Some("noted")).await;
    let route = lab.route(Some(lab.near_id), Some(lab.far_id));

    let said = message(lab.press(route).await);

    assert!(said.contains("The task stays where it was"), "{said}");
    assert!(!lab.is_locked());
    assert_eq!(lab.near.record(lab.task).task.state, TaskState::Running);
    assert_eq!(lab.far.tasks(), []);
    lab.reconnect().await;
    lab.press(route).await.unwrap();
    lab.assert_moved();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_was_lost_before_it_closed_the_task_closes_it_later() {
    let lab = Lab::with_answers_lost(Some("packed"), None).await;
    let route = lab.route(Some(lab.near_id), Some(lab.far_id));

    message(lab.press(route).await);

    assert!(lab.is_locked());
    lab.reconnect().await;
    let view = lab.look(route).await.unwrap();
    assert!(matches!(view, ComputerMoveView::Ready { .. }));
    assert!(!lab.is_locked());
    lab.near.loses_every("closed");
    lab.computers.stop().await;
    lab.computers.start().await.unwrap();
    lab.both_in_reach().await;

    let said = message(lab.press(route).await);

    assert!(said.contains("mac-mini opened the task as HA-1"), "{said}");
    lab.reconnect().await;
    lab.assert_moved();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_a_computer_that_is_gone_can_be_ended_here() {
    let lab = Lab::with_answers_lost(None, Some("opened")).await;
    let route = lab.route(Some(lab.near_id), Some(lab.far_id));
    message(lab.press(route).await);
    lab.computers.remove(lab.far_id).await.unwrap();

    let gone = lab.route(Some(lab.near_id), None);
    let said = message(lab.look(gone).await);
    assert!(said.contains("no longer in Settings > Computers"), "{said}");
    assert!(lab.is_locked());

    lab.computers
        .keep_moving_task(&lab.here, gone)
        .await
        .unwrap();

    assert!(!lab.is_locked());
    assert_eq!(lab.near.record(lab.task).task.state, TaskState::Running);
}

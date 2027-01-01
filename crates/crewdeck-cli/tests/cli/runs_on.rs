use std::collections::HashMap;
use std::ffi::OsStr;

use crewdeck_core::{
    AgentProfiles, AllComputers, Core, CoreParts, Host, KEYS_IN_MEMORY_NOTICE, MemorySecretStore,
};
use crewdeck_types::{
    AddDirection, AddProjectOn, AddServiceKey, AnswerCard, CardId, ChangeComputer, ChangedComputer,
    ComputerId, CoreAnswer, CoreCommand, FinishMode, MessageSent, MessageTo, NewAttachment,
    NotificationProblem, Project, ProjectCommand, ProjectId, ProjectSource, SecretText,
    SetFinishMode, SubmitText, WaitingMessage,
};

use super::*;
use crate::support::{git_output, init_repo};

struct Quiet;

impl Host for Quiet {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

async fn this_computer(side: &FarSide, device_id: DeviceId) -> AllComputers {
    let data_dir = side.path("here");
    fs::create_dir_all(&data_dir).unwrap();
    let store = Arc::new(Store::open(data_dir.join("crewdeck.db")).unwrap());
    store
        .writer()
        .settle_assistant_agent(AgentKind::Devin)
        .await
        .unwrap();
    let setup = SshSetup {
        program: "ssh".into(),
        user_config: Some(side.path("ssh/config")),
        system_config: None,
        folder: data_dir.join("computers"),
    };
    let core = Core::new(CoreParts {
        store: Arc::clone(&store),
        check_root: data_dir.clone(),
        data_dir,
        secrets: Arc::new(MemorySecretStore::default()),
        service_secrets: Arc::new(MemorySecretStore::default()),
        profiles: AgentProfiles::default(),
        check_profiles: HashMap::new(),
        inside_wsl: false,
        host: Arc::new(Quiet),
    });
    AllComputers {
        core: Arc::new(core),
        computers: Arc::new(Computers::new(store, setup, device_id)),
    }
}

async fn joined(side: &FarSide) -> (AllComputers, ComputerId) {
    let all = this_computer(side, DeviceId::new()).await;
    add(&all.computers, "box").await;
    let id = all.computers.list()[0].id;
    in_reach(&all.computers).await;
    (all, id)
}

async fn in_reach(computers: &Computers) {
    let mut views = computers.subscribe_views();
    let seen = async {
        while !computers.others().iter().any(|other| other.reachable) {
            views.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, seen).await.unwrap();
}

async fn out_of_reach(computers: &Computers, id: ComputerId) {
    computers.check_again(id).unwrap();
    until(computers, |connection| {
        matches!(connection, ComputerConnection::NotConnected { .. })
    })
    .await;
}

fn folder(path: &Path) -> ProjectSource {
    ProjectSource::Folder {
        path: path.display().to_string(),
    }
}

async fn project_on(all: &AllComputers, id: ComputerId, path: &Path) -> Project {
    init_repo(path);
    let input = AddProjectOn {
        computer_id: Some(id),
        source: folder(path),
    };
    all.add_project(input).await.unwrap()
}

fn message(computer_id: ComputerId, project_id: ProjectId, text: &str) -> MessageTo {
    MessageTo {
        computer_id,
        message: SubmitText {
            project_id,
            text: text.to_owned(),
            attachments: Vec::new(),
        },
    }
}

async fn waiting_until(
    computers: &Computers,
    what: impl Fn(&[WaitingMessage]) -> bool,
) -> Vec<WaitingMessage> {
    let deadline = Instant::now() + WAIT;
    loop {
        let waiting = computers.waiting_messages().await.unwrap();
        if what(&waiting) {
            return waiting;
        }
        assert!(Instant::now() < deadline, "{waiting:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn arrived(computers: &Computers, id: ComputerId) -> Vec<(String, usize)> {
    match computers.request(id, CoreCommand::Conversation).await {
        Ok(CoreAnswer::Conversation(conversation)) => conversation
            .messages
            .into_iter()
            .map(|message| (message.text, message.attachments.len()))
            .collect(),
        Ok(_) => panic!("another answer"),
        Err(error) => panic!("{error:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_wait_for_a_computer_out_of_reach_and_arrive_once_and_in_order() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let device_id = DeviceId::new();
    let all = this_computer(&side, device_id).await;
    let computers = &all.computers;
    add(computers, "box").await;
    let id = computers.list()[0].id;
    in_reach(computers).await;
    let project = project_on(&all, id, &side.path("harbor")).await.id;

    let sent = computers.send_message(message(id, project, "zero")).await;
    assert_eq!(sent.unwrap(), MessageSent::Arrived);
    assert!(computers.waiting_messages().await.unwrap().is_empty());

    drop(core);
    out_of_reach(computers, id).await;
    let mut first = message(id, project, "first");
    first.message.attachments.push(NewAttachment {
        name: "log.txt".to_owned(),
        base64: "bGluZQ==".to_owned(),
    });
    let sent = computers.send_message(first).await.unwrap();
    assert_eq!(sent, MessageSent::Waits);
    for text in ["second", "third"] {
        let sent = computers.send_message(message(id, project, text)).await;
        assert_eq!(sent.unwrap(), MessageSent::Waits);
    }
    let waiting = computers.waiting_messages().await.unwrap();
    assert_eq!(waiting[0].files, ["log.txt"]);
    let left = computers.cancel_message(id, waiting[1].id).await.unwrap();
    let texts = left.iter().map(|message| message.text.as_str());
    assert_eq!(texts.collect::<Vec<_>>(), ["first", "third"]);
    computers
        .cancel_message(id, waiting[1].id)
        .await
        .unwrap_err();

    let answer = CoreCommand::AnswerCard(AnswerCard {
        card_id: CardId::new(),
        option_id: Some("land".to_owned()),
        note: None,
    });
    let refused = computers.request(id, answer).await.err().unwrap();
    assert!(refused.message.contains("Nothing was sent"), "{refused:?}");
    assert_eq!(computers.waiting_messages().await.unwrap().len(), 2);

    computers.stop().await;
    let after_restart = this_computer(&side, device_id).await;
    let computers = &after_restart.computers;
    let _core = side.start_crewdeck_that_lets_computers_in();
    computers.start().await.unwrap();
    waiting_until(computers, <[_]>::is_empty).await;
    let all_arrived =
        [("zero", 0), ("first", 1), ("third", 0)].map(|(text, files)| (text.to_owned(), files));
    assert_eq!(arrived(computers, id).await, all_arrived);
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_cannot_arrive_says_why_and_lets_the_next_one_through() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let computers = &all.computers;
    let project = project_on(&all, id, &side.path("harbor")).await.id;
    let gone = ProjectId::new();
    let refused = computers.send_message(message(id, gone, "now")).await;
    assert!(refused.unwrap_err().message.contains("not found"));
    assert!(computers.waiting_messages().await.unwrap().is_empty());

    drop(core);
    out_of_reach(computers, id).await;
    for (project, text) in [(gone, "lost"), (project, "kept")] {
        computers
            .send_message(message(id, project, text))
            .await
            .unwrap();
    }
    let _core = side.start_crewdeck_that_lets_computers_in();
    computers.check_again(id).unwrap();
    let left = waiting_until(computers, |waiting| waiting.len() == 1).await;
    assert_eq!(left[0].text, "lost");
    let problem = left[0].problem.as_deref().unwrap();
    assert!(problem.contains("not found"), "{problem}");
    assert_eq!(arrived(computers, id).await, [("kept".to_owned(), 0)]);
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_that_wait_leave_the_list_when_their_computer_is_removed() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let computers = &all.computers;
    drop(core);
    out_of_reach(computers, id).await;
    let waits = computers.send_message(message(id, ProjectId::new(), "late"));
    assert_eq!(waits.await.unwrap(), MessageSent::Waits);

    let mut told = computers.subscribe_messages();
    assert_eq!(computers.waiting_messages().await.unwrap().len(), 1);
    computers.remove(id).await.unwrap();
    assert!(told.has_changed().unwrap());
    told.borrow_and_update();
    assert!(computers.waiting_messages().await.unwrap().is_empty());
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_is_cloned_over_ssh_and_a_failed_clone_leaves_nothing() {
    let side = FarSide::start();
    fs::write(
        side.path("home/.gitconfig"),
        "[url \"ssh://box/\"]\n\tinsteadOf = https://ssh.invalid/\n[url \"file:///\"]\n\tinsteadOf = https://file.invalid/\n",
    )
    .unwrap();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let repo = side.path("harbor");
    init_repo(&repo);
    let there = side.path("there");
    fs::create_dir_all(there.join("empty")).unwrap();
    let clone = |address: String, folder: &str| {
        all.add_project(AddProjectOn {
            computer_id: Some(id),
            source: ProjectSource::Clone {
                address,
                folder: Some(there.join(folder).display().to_string()),
            },
        })
    };
    let repo = repo.display();
    for (address, folder) in [
        (format!("box:{repo}"), "new/deep"),
        (format!("ssh://box{repo}"), "empty"),
        (format!("https://ssh.invalid{repo}"), "rewritten"),
    ] {
        let project = clone(address, folder).await.unwrap();
        let folder = there.join(folder);
        assert_eq!(
            Path::new(&project.repo_path).canonicalize().unwrap(),
            folder.canonicalize().unwrap()
        );
        assert_eq!(
            fs::read_to_string(folder.join("README.md")).unwrap(),
            "demo\n"
        );
    }
    assert_eq!(names_in(&there), ["empty", "new", "rewritten"]);
    assert_eq!(names_in(&there.join("new")), ["deep"]);

    for (address, reason) in [
        (format!("box:{repo}-missing"), "could not be cloned"),
        (
            format!("https://file.invalid{repo}"),
            "transport 'file' not allowed",
        ),
        (repo.to_string(), "write the whole address"),
    ] {
        let error = clone(address, "failed").await.unwrap_err();
        assert!(error.message.contains(reason), "{error:?}");
        assert_eq!(names_in(&there), ["empty", "new", "rewritten"]);
    }
    all.computers.stop().await;
}

async fn projects_there(computers: &Computers, id: ComputerId) -> Vec<Project> {
    match computers.request(id, CoreCommand::Settings).await {
        Ok(CoreAnswer::Settings(settings)) => settings.projects,
        _ => panic!("no settings"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_changes_its_computer_with_its_settings_and_comes_back() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let here = side.path("harbor");
    init_repo(&here);
    let input = AddProjectOn {
        computer_id: None,
        source: folder(&here),
    };
    let project = all.add_project(input).await.unwrap();
    for change in [
        CoreCommand::SetProjectFinishMode(SetFinishMode {
            project_id: project.id,
            finish_mode: FinishMode::PullRequest,
        }),
        CoreCommand::AddDirection(AddDirection {
            project_id: Some(project.id),
            text: "Small commits".to_owned(),
        }),
        CoreCommand::RememberCommand(ProjectCommand {
            project_id: project.id,
            command: "cargo build".to_owned(),
        }),
    ] {
        all.core.answer(change).await.unwrap();
    }
    let copy = |id| {
        let store = Arc::clone(&all.core.store);
        store.reader().unwrap().leaving_project(id).unwrap().copy
    };
    let before = copy(project.id);

    let clone_there = ChangeComputer {
        project_id: project.id,
        from: None,
        to: Some(id),
        source: ProjectSource::Clone {
            address: format!("box:{}", here.display()),
            folder: Some(side.path("cloned").display().to_string()),
        },
    };
    let changed = all.change_computer(clone_there).await.unwrap();
    let ChangedComputer::Changed { project: there } = changed else {
        panic!("{changed:?}");
    };
    assert_eq!(there.name, "harbor");
    let cloned = side.path("cloned").canonicalize().unwrap();
    assert_eq!(Path::new(&there.repo_path).canonicalize().unwrap(), cloned);
    assert_eq!(
        git_output(&cloned, &["rev-parse", "HEAD"]),
        git_output(&here, &["rev-parse", "HEAD"])
    );
    assert!(
        all.core
            .store
            .reader()
            .unwrap()
            .projects()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        projects_there(&all.computers, id).await,
        std::slice::from_ref(&there)
    );

    let same = ChangeComputer {
        project_id: there.id,
        from: Some(id),
        to: Some(id),
        source: folder(&here),
    };
    all.change_computer(same.clone()).await.unwrap_err();
    let back = all
        .change_computer(ChangeComputer { to: None, ..same })
        .await
        .unwrap();
    let ChangedComputer::Changed { project: back } = back else {
        panic!("{back:?}");
    };
    assert_eq!(copy(back.id), before);
    assert!(projects_there(&all.computers, id).await.is_empty());
    all.computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_with_open_tasks_stays_where_it_is() {
    let side = FarSide::start();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let here = side.path("harbor");
    init_repo(&here);
    let input = AddProjectOn {
        computer_id: None,
        source: folder(&here),
    };
    let project = all.add_project(input).await.unwrap();
    let writer = all.core.store.writer();
    writer
        .create_task(project.id, "Fix it", "Fix it")
        .await
        .unwrap();
    let change = ChangeComputer {
        project_id: project.id,
        from: None,
        to: Some(id),
        source: folder(&here),
    };
    let refused = all.change_computer(change).await.unwrap_err();
    assert!(refused.message.contains("1 open task;"), "{refused:?}");
    assert!(projects_there(&all.computers, id).await.is_empty());
    all.computers.stop().await;
}

fn files_with(dir: &Path, secret: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_with(&path, secret));
        } else if fs::read(&path)
            .unwrap()
            .windows(secret.len())
            .any(|part| part == secret.as_bytes())
        {
            found.push(path);
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_typed_for_another_computer_goes_there_once_and_stays_there() {
    const SECRET: &str = "crossing-secret-4711";
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    assert!(core.stderr().contains(KEYS_IN_MEMORY_NOTICE));
    let (all, id) = joined(&side).await;
    let key = || {
        CoreCommand::AddServiceKey(AddServiceKey {
            service: "Registry".to_owned(),
            name: "work".to_owned(),
            value: SecretText::new(SECRET.to_owned()),
        })
    };
    let answer = all.computers.request(id, key()).await.unwrap();
    let CoreAnswer::ServiceKeys(keys) = &answer else {
        panic!("another answer");
    };
    assert_eq!(keys.len(), 1);
    for command in [
        CoreCommand::ServiceKeys,
        CoreCommand::Settings,
        CoreCommand::Snapshot,
    ] {
        let answer = all.computers.request(id, command).await.unwrap();
        assert!(!serde_json::to_string(&answer).unwrap().contains(SECRET));
    }
    assert!(!serde_json::to_string(&answer).unwrap().contains(SECRET));

    drop(core);
    out_of_reach(&all.computers, id).await;
    let refused = all.computers.request(id, key()).await.err().unwrap();
    assert!(!refused.message.contains(SECRET));
    assert!(all.computers.waiting_messages().await.unwrap().is_empty());
    all.computers.stop().await;
    assert_eq!(
        files_with(&side.path("here"), SECRET),
        Vec::<PathBuf>::new()
    );
}

#[test]
fn the_sign_in_command_finds_the_program_in_a_login_shell_there() {
    let side = FarSide::start();
    let tools = side.path("tools");
    fs::create_dir_all(&tools).unwrap();
    let devin = tools.join("devin");
    fs::write(&devin, "#!/bin/sh\necho \"devin got: $*\"\n").unwrap();
    fs::set_permissions(&devin, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("export PATH='{}':\"$PATH\"\n", tools.display());
    for profile in [".profile", ".zprofile"] {
        fs::write(side.path("home").join(profile), &path).unwrap();
    }
    let shown = crewdeck_core::command_there("box", "devin auth login --force-manual-token-flow");
    let config = side.path("ssh/config");
    let ours = format!("ssh -F '{}' ", config.display());
    let output = Command::new("sh")
        .args([
            OsStr::new("-c"),
            OsStr::new(&shown.replacen("ssh ", &ours, 1)),
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        said.contains("devin got: auth login --force-manual-token-flow"),
        "{output:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_whose_answer_was_lost_is_sent_again_and_arrives_once() {
    let side = FarSide::start();
    let lose_the_answer = side.path("lose-the-answer");
    fs::write(
        side.path("bin/crewdeck-cli"),
        format!(
            "#!/bin/sh\n'{}' \"$@\" | while IFS= read -r line; do\n  case \"$line\" in *'\"kind\":\"message\"'*) [ -e '{lost}' ] && rm '{lost}' && kill 0 ;; esac\n  printf '%s\\n' \"$line\"\ndone\n",
            env!("CARGO_BIN_EXE_crewdeck-cli"),
            lost = lose_the_answer.display()
        ),
    )
    .unwrap();
    let _core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let computers = &all.computers;
    let project = project_on(&all, id, &side.path("harbor")).await.id;

    fs::write(&lose_the_answer, "").unwrap();
    let sent = computers.send_message(message(id, project, "once")).await;
    assert_eq!(sent.unwrap(), MessageSent::Waits);
    assert!(!lose_the_answer.exists());
    let waiting = computers.waiting_messages().await.unwrap();
    assert!(waiting[0].may_have_arrived, "{waiting:?}");

    computers.check_again(id).unwrap();
    waiting_until(computers, <[_]>::is_empty).await;
    assert_eq!(arrived(computers, id).await, [("once".to_owned(), 0)]);
    computers.stop().await;
}

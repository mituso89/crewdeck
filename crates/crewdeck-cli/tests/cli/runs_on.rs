use std::collections::HashMap;
use std::ffi::OsStr;

use crewdeck_core::{
    AgentProfiles, AllComputers, CopyAnswer, CopyAsk, Core, CoreParts, Host, KEYS_IN_MEMORY_NOTICE,
    MemorySecretStore,
};
use crewdeck_types::{
    AddDirection, AddHook, AddProjectCheck, AddProjectOn, AddServiceKey, AnswerCard, CardId,
    ChangeComputer, ChangedComputer, ComputerId, CoreAnswer, CoreCommand, CreateSchedule,
    FinishMode, HookEvent, HookKind, MessageSent, MessageTo, NewAttachment, NotificationProblem,
    Project, ProjectCommand, ProjectId, ProjectSource, ScheduleRule, SecretText, SetFinishMode,
    SubmitText, TicketSettings, WaitingMessage,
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
    let remote_access = RemoteAccess::only_from(data_dir.join("policy.json"));
    let setup = SshSetup {
        program: "ssh".into(),
        user_config: Some(side.path("ssh/config")),
        system_config: None,
        folder: data_dir.join("computers"),
        remote_access: remote_access.clone(),
    };
    let core = Arc::new(Core::new(CoreParts {
        store: Arc::clone(&store),
        check_root: data_dir.clone(),
        data_dir,
        device_id,
        secrets: Arc::new(MemorySecretStore::default()),
        service_secrets: Arc::new(MemorySecretStore::default()),
        profiles: AgentProfiles::default(),
        check_profiles: HashMap::new(),
        inside_wsl: false,
        remote_access,
        host: Arc::new(Quiet),
    }));
    AllComputers {
        computers: Arc::new(Computers::new(&core, setup)),
        core,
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

async fn hear_take_over(all: &AllComputers, device_id: DeviceId) -> Vec<String> {
    let took_over = CopyAsk::TookOver {
        of: device_id,
        name: "laptop".to_owned(),
        number: 1,
        copied_at_ms: None,
        works: Vec::new(),
    };
    match all.core.copies.answer(DeviceId::new(), took_over).await {
        Ok(CopyAnswer::Stopped { there: Some(there) }) => {
            there.missed.into_iter().map(|missed| missed.text).collect()
        }
        Ok(_) => panic!("not stopped"),
        Err(error) => panic!("{error:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_take_over_a_message_that_waits_is_named_and_not_sent() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let device_id = DeviceId::new();
    let all = this_computer(&side, device_id).await;
    let computers = &all.computers;
    add(computers, "box").await;
    let id = computers.list()[0].id;
    in_reach(computers).await;
    let project = project_on(&all, id, &side.path("harbor")).await.id;
    drop(core);
    out_of_reach(computers, id).await;
    let sent = computers.send_message(message(id, project, "kept")).await;
    assert_eq!(sent.unwrap(), MessageSent::Waits);

    let missed = hear_take_over(&all, device_id).await;
    assert_eq!(missed, ["Still waited for box: kept"]);

    let _core = side.start_crewdeck_that_lets_computers_in();
    computers.check_again(id).unwrap();
    in_reach(computers).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(arrived(computers, id).await.is_empty());
    let waiting = computers.waiting_messages().await.unwrap();
    assert_eq!(waiting.len(), 1);
    let left = computers.cancel_message(id, waiting[0].id).await.unwrap();
    assert!(left.is_empty());

    let refused = computers.send_message(message(id, project, "late")).await;
    let refused = refused.unwrap_err().message;
    assert!(refused.starts_with("laptop took over"), "{refused}");
    assert!(arrived(computers, id).await.is_empty());
    computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_message_around_a_take_over_is_named_or_refused() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let device_id = DeviceId::new();
    let all = this_computer(&side, device_id).await;
    let computers = &all.computers;
    add(computers, "box").await;
    let id = computers.list()[0].id;
    in_reach(computers).await;
    drop(core);
    out_of_reach(computers, id).await;
    let project = ProjectId::new();

    let writing = async {
        let mut kept = Vec::new();
        for number in 0..100 {
            let text = format!("message {number}");
            match computers.send_message(message(id, project, &text)).await {
                Ok(sent) => {
                    assert_eq!(sent, MessageSent::Waits);
                    kept.push(format!("Still waited for box: {text}"));
                }
                Err(_) => break,
            }
        }
        kept
    };
    let (kept, mut missed) = tokio::join!(writing, hear_take_over(&all, device_id));
    missed.sort_by_key(|text| text.rsplit(' ').next().unwrap().parse::<u32>().unwrap());
    assert_eq!(missed, kept);

    let refused = computers.send_message(message(id, project, "late")).await;
    let refused = refused.unwrap_err().message;
    assert!(refused.starts_with("laptop took over"), "{refused}");
    assert_eq!(
        computers.waiting_messages().await.unwrap().len(),
        kept.len()
    );
    computers.stop().await;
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

fn clones_wait(side: &FarSide) {
    let program = side.path("bin/git-upload-pack");
    let (started, go) = (side.path("started"), side.path("go"));
    fs::write(
        &program,
        format!(
            "#!/bin/sh\n: > '{}'\nwhile [ ! -e '{}' ]; do sleep 0.05; done\nexec /usr/bin/git-upload-pack \"$@\"\n",
            started.display(),
            go.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
}

async fn while_it_clones(
    all: &AllComputers,
    cloning: &FarSide,
    change: ChangeComputer,
    meanwhile: impl Future<Output = ()>,
) -> ChangedComputer {
    let (started, go) = (cloning.path("started"), cloning.path("go"));
    for file in [&started, &go] {
        let _ = fs::remove_file(file);
    }
    let meanwhile = async {
        let deadline = Instant::now() + WAIT;
        while !started.exists() {
            assert!(Instant::now() < deadline, "the clone did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        meanwhile.await;
        fs::write(&go, "").unwrap();
    };
    let (changed, ()) = tokio::join!(all.change_computer(change), meanwhile);
    changed.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_whose_settings_change_during_the_clone_is_not_removed() {
    let side = FarSide::start();
    clones_wait(&side);
    let _core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let here = side.path("harbor");
    init_repo(&here);
    let input = AddProjectOn {
        computer_id: None,
        source: folder(&here),
    };
    let project_id = all.add_project(input).await.unwrap().id;
    let remembered = |command: &str| ProjectCommand {
        project_id,
        command: command.to_owned(),
    };
    for command in ["cargo build", "cargo test"] {
        let remember = CoreCommand::RememberCommand(remembered(command));
        all.core.answer(remember).await.unwrap();
    }
    let tickets = TicketSettings {
        project_id,
        organization: "example".to_owned(),
        azure_project: "Shop".to_owned(),
        send_comments: true,
    };
    let writer = all.core.store.writer();
    writer.set_ticket_settings(tickets).await.unwrap();
    let clone_into = |name: &str| ChangeComputer {
        project_id,
        from: None,
        to: Some(id),
        source: ProjectSource::Clone {
            address: format!("box:{}", here.display()),
            folder: Some(side.path(name).display().to_string()),
        },
    };
    let changed = while_it_clones(&all, &side, clone_into("first"), async {
        for change in [
            CoreCommand::AddProjectCheck(AddProjectCheck {
                project_id,
                command: "cargo clippy".to_owned(),
                minutes: 5,
            }),
            CoreCommand::RememberCommand(remembered("cargo check")),
            CoreCommand::RemoveTicketSettings { project_id },
        ] {
            all.core.answer(change).await.unwrap();
        }
    })
    .await;
    let ChangedComputer::OnBoth { reason, .. } = changed else {
        panic!("{changed:?}");
    };
    assert!(
        reason.contains("ticket settings, required checks and remembered commands changed"),
        "{reason}"
    );
    let left = || {
        let reader = all.core.store.reader().unwrap();
        reader.leaving_project(project_id)
    };
    let kept = left().unwrap().copy;
    assert!(!reason.contains("hooks"), "{reason}");
    assert_eq!(kept.tickets, None);
    assert_eq!(kept.checks[0].command, "cargo clippy");
    assert_eq!(
        kept.remembered_commands,
        ["cargo build", "cargo test", "cargo check"]
    );

    let add_hook = |name: &str| {
        CoreCommand::AddHook(AddHook {
            name: name.to_owned(),
            project_id: Some(project_id),
            kind: HookKind::Webhook,
            events: vec![HookEvent::TaskFinished],
            address: Some(SecretText::new("https://hooks.invalid/secret".to_owned())),
            command: None,
        })
    };
    let create_schedule = |name: &str| {
        CoreCommand::CreateSchedule(CreateSchedule {
            project_id,
            name: name.to_owned(),
            text: "Look at the open issues".to_owned(),
            rule: ScheduleRule::parse("weekdays", "09:00", "UTC").unwrap(),
        })
    };
    let hooks_and_schedules = async || {
        let Ok(CoreAnswer::Hooks(hooks)) = all.core.answer(CoreCommand::Hooks).await else {
            panic!("no hooks");
        };
        let Ok(CoreAnswer::Schedules(schedules)) = all.core.answer(CoreCommand::Schedules).await
        else {
            panic!("no schedules");
        };
        (hooks, schedules)
    };
    let changed = while_it_clones(&all, &side, clone_into("second"), async {
        for change in [add_hook("Team chat"), create_schedule("Morning")] {
            all.core.answer(change).await.unwrap();
        }
    })
    .await;
    let ChangedComputer::OnBoth { reason, .. } = changed else {
        panic!("{changed:?}");
    };
    assert!(
        reason.contains("hooks and schedules were added or removed"),
        "{reason}"
    );
    let (hooks, schedules) = hooks_and_schedules().await;
    assert_eq!(hooks[0].name, "Team chat");
    assert_eq!(schedules[0].name, "Morning");

    let (hook_id, schedule_id) = (hooks[0].id, schedules[0].id);
    let changed = while_it_clones(&all, &side, clone_into("third"), async {
        for change in [
            CoreCommand::DeleteHook { hook_id },
            add_hook("New team chat"),
            CoreCommand::DeleteSchedule { schedule_id },
            create_schedule("New morning"),
        ] {
            all.core.answer(change).await.unwrap();
        }
    })
    .await;
    let ChangedComputer::OnBoth { reason, .. } = changed else {
        panic!("{changed:?}");
    };
    assert!(
        reason.contains("hooks and schedules were added or removed"),
        "{reason}"
    );
    let (hooks, schedules) = hooks_and_schedules().await;
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].name, "New team chat");
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].name, "New morning");

    let changed = while_it_clones(&all, &side, clone_into("fourth"), async {
        for change in [CoreCommand::ForgetCommand, CoreCommand::RememberCommand] {
            let change = change(remembered("cargo build"));
            all.core.answer(change).await.unwrap();
        }
    })
    .await;
    assert!(
        matches!(changed, ChangedComputer::Changed { .. }),
        "{changed:?}"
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
    all.computers.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_that_a_message_waits_for_after_the_clone_is_not_removed() {
    let (old, new) = (FarSide::start(), FarSide::start());
    clones_wait(&new);
    let config = old.path("ssh/config");
    let both = [&old, &new].map(|side| fs::read_to_string(side.path("ssh/config")).unwrap());
    let [ours, theirs] = both;
    let theirs = theirs
        .replace("Host box", "Host newer")
        .replace("Host far", "Host unused");
    fs::write(&config, format!("{ours}{theirs}")).unwrap();
    let core = old.start_crewdeck_that_lets_computers_in();
    let _newer = new.start_crewdeck_that_lets_computers_in();
    let (all, from) = joined(&old).await;
    let computers = &all.computers;
    add(computers, "newer").await;
    let to = computers.list()[1].id;
    let mut views = computers.subscribe_views();
    let seen = async {
        while computers.others().len() < 2 {
            views.changed().await.unwrap();
        }
    };
    tokio::time::timeout(WAIT, seen).await.unwrap();
    let project = project_on(&all, from, &old.path("harbor")).await;
    let remember = CoreCommand::RememberCommand(ProjectCommand {
        project_id: project.id,
        command: "cargo build".to_owned(),
    });
    computers.request(from, remember).await.unwrap();
    let source = new.path("source");
    init_repo(&source);

    let change = ChangeComputer {
        project_id: project.id,
        from: Some(from),
        to: Some(to),
        source: ProjectSource::Clone {
            address: format!("box:{}", source.display()),
            folder: Some(new.path("cloned").display().to_string()),
        },
    };
    let changed = while_it_clones(&all, &new, change, async {
        drop(core);
        out_of_reach(computers, from).await;
        let sent = computers.send_message(message(from, project.id, "late"));
        assert_eq!(sent.await.unwrap(), MessageSent::Waits);
    })
    .await;
    let ChangedComputer::OnBoth { reason, .. } = changed else {
        panic!("{changed:?}");
    };
    assert!(reason.contains("1 message still waits"), "{reason}");
    assert!(reason.contains("could not check"), "{reason}");

    let _core = old.start_crewdeck_that_lets_computers_in();
    computers.check_again(from).unwrap();
    waiting_until(computers, <[_]>::is_empty).await;
    assert_eq!(arrived(computers, from).await, [("late".to_owned(), 0)]);
    match computers.request(from, CoreCommand::Settings).await {
        Ok(CoreAnswer::Settings(settings)) => {
            assert_eq!(settings.projects, [project]);
            assert_eq!(settings.remembered_commands[0].command, "cargo build");
        }
        _ => panic!("no settings"),
    }
    computers.stop().await;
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

#[tokio::test(flavor = "multi_thread")]
async fn a_policy_keeps_projects_and_messages_on_this_computer_until_it_ends() {
    let side = FarSide::start();
    let core = side.start_crewdeck_that_lets_computers_in();
    let (all, id) = joined(&side).await;
    let there = project_on(&all, id, &side.path("harbor")).await.id;
    drop(core);
    out_of_reach(&all.computers, id).await;
    let early = message(id, there, "before the policy");
    let sent = all.computers.send_message(early).await.unwrap();
    assert_eq!(sent, MessageSent::Waits);

    let policy = side.path("here/policy.json");
    fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    let _core = side.start_crewdeck_that_lets_computers_in();
    init_repo(&side.path("local"));
    let here = AddProjectOn {
        computer_id: None,
        source: folder(&side.path("local")),
    };
    let here = all.add_project(here).await.unwrap().id;
    let leave = ChangeComputer {
        project_id: here,
        from: None,
        to: Some(id),
        source: folder(&side.path("harbor")),
    };
    let add = AddProjectOn {
        computer_id: Some(id),
        source: folder(&side.path("local")),
    };
    let late = message(id, there, "while it is off");
    let refused = [
        all.change_computer(leave).await.err(),
        all.add_project(add).await.err(),
        all.sign_ins(id).await.err(),
        all.computers.send_message(late).await.err(),
    ];
    for error in refused {
        let message = error.unwrap().message;
        assert!(
            message.starts_with("remote access is turned off on this computer by "),
            "{message}"
        );
    }
    let projects = all.core.store.reader().unwrap().projects().unwrap();
    assert!(projects.iter().any(|project| project.id == here));
    assert_eq!(all.computers.waiting_messages().await.unwrap().len(), 1);

    fs::remove_file(policy).unwrap();
    waiting_until(&all.computers, <[_]>::is_empty).await;
    let arrived = arrived(&all.computers, id).await;
    assert_eq!(arrived, [("before the policy".to_owned(), 0)]);
    all.computers.stop().await;
}

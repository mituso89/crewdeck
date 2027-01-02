#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

#[path = "support/requests.rs"]
mod numbered_requests;

use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::io::Write as _;
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{
    AgentProfiles, Computers, CopyAnswer, CopyAsk, Core, CoreParts, Host, MemorySecretStore,
    RemoteAccess, SshSetup, open_store,
};
use crewdeck_store::{NewMovedTask, Store};
#[cfg(unix)]
use crewdeck_types::SubmitText;
use crewdeck_types::{
    AddDirection, ComputerId, CoreAnswer, CoreCommand, CoreReply, DeviceId, DirectMoveAnswer,
    DirectMoveStep, InboxMessageBody, InboxRecipient, MovedHere, NotificationProblem, ProjectId,
    SavedStart, TakenOver, TaskId, TaskState, moved_here,
};
use numbered_requests::numbered;

const CARRIED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn direction(text: &str) -> CoreCommand {
    CoreCommand::AddDirection(AddDirection {
        project_id: None,
        text: text.to_owned(),
    })
}

struct QuietHost;

impl Host for QuietHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

fn open_core(dir: &Path, device_id: DeviceId) -> Arc<Core> {
    Arc::new(Core::new(CoreParts {
        store: Arc::new(open_store(&dir.join("crewdeck.db")).unwrap()),
        data_dir: dir.to_path_buf(),
        device_id,
        check_root: dir.to_path_buf(),
        secrets: Arc::new(MemorySecretStore::default()),
        service_secrets: Arc::new(MemorySecretStore::default()),
        profiles: AgentProfiles::default(),
        check_profiles: HashMap::new(),
        inside_wsl: false,
        remote_access: RemoteAccess::only_from(dir.join("policy.json")),
        host: Arc::new(QuietHost),
    }))
}

fn start(have: Option<&str>) -> CopyAsk {
    CopyAsk::Start {
        name: "laptop".to_owned(),
        have: have.map(str::to_owned),
    }
}

fn took_over(of: DeviceId, number: i64) -> CopyAsk {
    CopyAsk::TookOver {
        of,
        name: "laptop".to_owned(),
        number,
        copied_at_ms: Some(0),
        works: Vec::new(),
    }
}

async fn pages_to_send(core: &Core, laptop: DeviceId, have: Option<&str>) -> (String, u32, u32) {
    match core.copies.answer(laptop, start(have)).await.unwrap() {
        CopyAnswer::Plan { plan } => (
            plan.copy,
            plan.changed.iter().map(|run| run.count).sum(),
            plan.page_count,
        ),
        _ => panic!("no plan"),
    }
}

async fn keep(core: &Core, laptop: DeviceId, copy: &str) {
    let kept = CopyAsk::Kept {
        copy: copy.to_owned(),
    };
    core.copies.answer(laptop, kept).await.unwrap();
}

async fn with_a_copy_after_a_restart(dir: &Path, laptop: DeviceId) -> Arc<Core> {
    let device_id = DeviceId::new();
    let core = open_core(dir, device_id);
    let (copy, _, _) = pages_to_send(&core, laptop, None).await;
    keep(&core, laptop, &copy).await;
    core.store.may_leave().await.unwrap();
    core.store.close().await;
    drop(core);
    open_core(dir, device_id)
}

fn messages_to_the_assistant(store: &Store) -> Vec<String> {
    store
        .reader()
        .unwrap()
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap()
        .into_iter()
        .filter_map(|message| match message.body {
            InboxMessageBody::TimerFired { payload, .. } => Some(payload),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_restart_nothing_leaves_until_the_laptop_was_heard_and_then_the_assistant_is_told()
{
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let core = with_a_copy_after_a_restart(dir.path(), laptop).await;
    let timers = crewdeck_core::start_timers(Arc::clone(&core.store));

    let stays = core.store.before_leaving().await.unwrap_err();
    assert!(stays.0.contains("laptop keeps a copy"), "{stays}");
    let request = numbered(DeviceId::new(), direction("work here goes on"));
    assert!(core.carry_out(request).await.is_ok());
    let view = core.copies.view().await.unwrap();
    assert!(view.nothing_leaves.is_some());
    assert!(!view.holders[0].heard);

    core.copies.answer(laptop, start(None)).await.unwrap();
    assert_eq!(core.store.may_leave().await, Ok(()));
    assert_eq!(core.copies.view().await.unwrap().nothing_leaves, None);
    let told = async {
        while messages_to_the_assistant(&core.store).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), told)
        .await
        .unwrap();
    let message = &messages_to_the_assistant(&core.store)[0];
    for named in [
        "can leave this computer again",
        "comment_on_ticket",
        "change_ticket_state",
        "create_ticket",
    ] {
        assert!(message.contains(named), "{named}: {message}");
    }
    timers.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_held_back_goes_on_when_the_laptop_is_heard_also_after_another_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, device_id) = (DeviceId::new(), DeviceId::new());
    let core = open_core(dir.path(), device_id);
    let (copy, _, _) = pages_to_send(&core, laptop, None).await;
    keep(&core, laptop, &copy).await;
    core.store.close().await;
    drop(core);

    let core = open_core(dir.path(), device_id);
    let writer = core.store.writer();
    let project = writer.create_project("harbor", "/harbor").await.unwrap();
    let task = writer.create_task(project.id, "Lamp", "").await.unwrap();
    let stays = core.store.before_leaving().await.unwrap_err();
    writer.hold_back_task(task.id, &stays).await.unwrap();
    let state = |core: &Core| core.store.reader().unwrap().task(task.id).unwrap();
    assert_eq!(state(&core).unwrap().state, TaskState::Waiting);
    core.store.close().await;
    drop(core);

    let core = open_core(dir.path(), device_id);
    let timers = crewdeck_core::start_timers(Arc::clone(&core.store));
    assert_eq!(state(&core).unwrap().state, TaskState::Waiting);
    core.copies.answer(laptop, start(None)).await.unwrap();
    assert_eq!(state(&core).unwrap().state, TaskState::Queued);
    let told = async {
        while messages_to_the_assistant(&core.store).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), told)
        .await
        .unwrap();
    assert!(messages_to_the_assistant(&core.store)[0].contains("crewmate in the cloud"));
    timers.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_laptop_that_is_gone_for_good_can_be_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let core = with_a_copy_after_a_restart(dir.path(), laptop).await;
    assert!(core.store.before_leaving().await.is_err());
    let forget = CoreCommand::ForgetCopy { device_id: laptop };
    let Ok(CoreAnswer::Copies(left)) = core.answer(forget).await else {
        panic!("not forgotten");
    };
    assert!(left.holders.is_empty());
    assert_eq!(core.store.before_leaving().await, Ok(()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_copy_is_made_before_something_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let core = open_core(dir.path(), DeviceId::new());
    let (first, _, _) = pages_to_send(&core, laptop, None).await;
    keep(&core, laptop, &first).await;
    core.answer(direction("something new")).await.unwrap();

    let store = Arc::clone(&core.store);
    let leaving = tokio::spawn(async move { store.before_leaving().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!leaving.is_finished());
    let (second, _, _) = pages_to_send(&core, laptop, Some(&first)).await;
    assert_ne!(first, second);
    assert!(!leaving.is_finished());
    keep(&core, laptop, &second).await;
    let left = tokio::time::timeout(Duration::from_secs(5), leaving).await;
    assert_eq!(left.unwrap().unwrap(), Ok(()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_computer_that_keeps_no_copy_holds_nothing_back() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, other) = (DeviceId::new(), DeviceId::new());
    let core = open_core(dir.path(), DeviceId::new());
    let soon = Duration::from_secs(5);

    core.copies.answer(other, CopyAsk::NoCopy).await.unwrap();
    let left = tokio::time::timeout(soon, core.store.before_leaving()).await;
    assert_eq!(left.unwrap(), Ok(()));

    let (first, _, _) = pages_to_send(&core, laptop, None).await;
    keep(&core, laptop, &first).await;
    let store = Arc::clone(&core.store);
    let leaving = tokio::spawn(async move { store.before_leaving().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!leaving.is_finished());
    core.copies.answer(laptop, CopyAsk::NoCopy).await.unwrap();
    let left = tokio::time::timeout(soon, leaving).await;
    assert_eq!(left.unwrap().unwrap(), Ok(()));
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_changed_pages_are_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let core = open_core(dir.path(), DeviceId::new());
    let (first, sent, all) = pages_to_send(&core, laptop, None).await;
    assert_eq!(sent, all);
    keep(&core, laptop, &first).await;
    let (same, sent, _) = pages_to_send(&core, laptop, Some(&first)).await;
    assert_eq!((same, sent), (first.clone(), 0));

    core.answer(direction("one change")).await.unwrap();
    let (_, sent, all) = pages_to_send(&core, laptop, Some(&first)).await;
    assert!(sent > 0 && sent < all / 4, "{sent} of {all}");

    let unknown = core
        .copies
        .answer(laptop, start(Some("old")))
        .await
        .unwrap();
    assert!(matches!(unknown, CopyAnswer::SendPages { .. }));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_message_written_while_git_is_asked_is_named() {
    const WRITTEN: &str = "written while Git was asked";
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("harbor");
    let run = |program: &str, args: &[&OsStr]| {
        assert!(Command::new(program).args(args).status().unwrap().success());
    };
    run("git", &["init".as_ref(), "-q".as_ref(), repo.as_os_str()]);
    let device_id = DeviceId::new();
    let core = open_core(dir.path(), device_id);
    let writer = core.store.writer();
    let path = repo.display().to_string();
    let project_id = writer.create_project("harbor", path).await.unwrap().id;

    let (config, real) = (repo.join(".git/config"), repo.join(".git/config.real"));
    std::fs::rename(&config, &real).unwrap();
    run("mkfifo", &[config.as_os_str()]);
    let (asks, git_asks) = tokio::sync::oneshot::channel();
    let pipe = config.clone();
    std::thread::spawn(move || {
        let held = std::fs::OpenOptions::new().write(true).open(pipe).unwrap();
        let _ = asks.send(held);
    });
    let copies = Arc::clone(&core.copies);
    let hearing = tokio::spawn(async move {
        copies
            .answer(DeviceId::new(), took_over(device_id, 1))
            .await
    });

    let soon = Duration::from_secs(10);
    let mut held = tokio::time::timeout(soon, git_asks).await.unwrap().unwrap();
    let message = CoreCommand::SubmitText(SubmitText {
        project_id,
        text: "sent after the stop".to_owned(),
        attachments: Vec::new(),
    });
    let refused = core.answer(message).await.err().unwrap().message;
    assert!(
        refused.contains("laptop took over the work of this computer"),
        "{refused}"
    );
    writer.post_user_message(project_id, WRITTEN).await.unwrap();
    std::fs::rename(&real, &config).unwrap();
    held.write_all(&std::fs::read(&config).unwrap()).unwrap();
    drop(held);

    let heard = tokio::time::timeout(soon, hearing).await.unwrap().unwrap();
    let Ok(CopyAnswer::Stopped { there: Some(there) }) = heard else {
        panic!("not stopped");
    };
    let named: Vec<_> = there.missed.iter().map(|missed| &missed.text).collect();
    assert_eq!(named, [WRITTEN]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_never_arrived_is_listed_only_after_the_work_here_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let device_id = DeviceId::new();
    let core = open_core(dir.path(), device_id);
    let writer = core.store.writer();
    let project = writer.create_project("harbor", "/harbor").await.unwrap();
    let mut works = [core.copies.work_here(), core.copies.work_here()];
    let hear = || {
        let copies = Arc::clone(&core.copies);
        tokio::spawn(async move {
            copies
                .answer(DeviceId::new(), took_over(device_id, 1))
                .await
        })
    };
    let hearing = [hear(), hear()];
    let soon = Duration::from_secs(10);
    for (title, work) in ["first", "last"].into_iter().zip(&mut works) {
        tokio::time::timeout(soon, work.until_stopped())
            .await
            .unwrap();
        writer.create_task(project.id, title, "").await.unwrap();
    }
    assert!(core.copies.is_stopped());
    assert_eq!(core.copies.view().await.unwrap().taken_over, None);
    let [first, last] = works;
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(hearing.iter().all(|hearing| !hearing.is_finished()));
    drop(last);

    for hearing in hearing {
        let heard = tokio::time::timeout(soon, hearing).await.unwrap().unwrap();
        let Ok(CopyAnswer::Stopped { there: Some(there) }) = heard else {
            panic!("not stopped");
        };
        let named: Vec<_> = there.missed.iter().map(|missed| &missed.text).collect();
        assert_eq!(named, ["first (queued)", "last (queued)"]);
    }
}

#[tokio::test]
async fn work_that_does_not_end_is_named_in_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let device_id = DeviceId::new();
    let core = open_core(dir.path(), device_id);
    let _work = core.copies.work_here();
    tokio::time::pause();
    let heard = core
        .copies
        .answer(DeviceId::new(), took_over(device_id, 1))
        .await;
    let Ok(CopyAnswer::Stopped { there: Some(there) }) = heard else {
        panic!("not stopped");
    };
    assert_eq!(there.missed.len(), 1);
    assert!(
        there.missed[0]
            .text
            .contains("had not ended when this list was made"),
        "{there:?}"
    );
}

async fn with_a_moved_task_after_the_copy(dir: &Path, laptop: DeviceId) -> (Arc<Core>, String) {
    let core = open_core(dir, DeviceId::new());
    let writer = core.store.writer();
    let project = writer.create_project("harbor", "/harbor").await.unwrap();
    let (copy, _, _) = pages_to_send(&core, laptop, None).await;
    keep(&core, laptop, &copy).await;
    let moved = NewMovedTask {
        project_id: project.id,
        title: "Lamp".to_owned(),
        brief: String::new(),
        moved: MovedHere {
            saved: SavedStart {
                from_task_id: TaskId::new(),
                base: "main".to_owned(),
                head: CARRIED.to_owned(),
                start: CARRIED.to_owned(),
            },
            carried_as: Some(CARRIED.to_owned()),
            key: "HA-7".to_owned(),
            report: None,
            answers: Vec::new(),
        },
        files: Vec::new(),
    };
    writer.open_moved_task(moved).await.unwrap();
    (core, copy)
}

fn came_from(core: &Core) -> TaskId {
    let reader = core.store.reader().unwrap();
    let task = reader.all_tasks().unwrap()[0].id;
    let events = reader.task_record(task).unwrap().unwrap().events;
    moved_here(&events).unwrap().saved.from_task_id
}

async fn asked(core: &Core, step: DirectMoveStep) -> DirectMoveAnswer {
    match core.answer(CoreCommand::DirectMove(step)).await.unwrap() {
        CoreAnswer::DirectMove(answer) => answer,
        _ => panic!("another answer"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_task_counts_as_opened_only_after_the_copy_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let (core, first) = with_a_moved_task_after_the_copy(dir.path(), laptop).await;
    let (id, commit) = (came_from(&core), CARRIED.to_owned());

    for step in [
        DirectMoveStep::Open {
            id,
            commit: commit.clone(),
            project_id: ProjectId::new(),
        },
        DirectMoveStep::Settle {
            id,
            commit: commit.clone(),
        },
    ] {
        assert_eq!(asked(&core, step).await, DirectMoveAnswer::CopyIsBehind);
    }
    let waiting = Arc::clone(&core);
    let opened =
        tokio::spawn(
            async move { asked(&waiting, DirectMoveStep::WaitForCopy { id, commit }).await },
        );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!opened.is_finished());
    let (second, _, _) = pages_to_send(&core, laptop, Some(&first)).await;
    assert!(!opened.is_finished());
    keep(&core, laptop, &second).await;

    let opened = tokio::time::timeout(Duration::from_secs(5), opened).await;
    let opened = opened.unwrap().unwrap();
    assert!(matches!(&opened, DirectMoveAnswer::Opened { key, .. } if key == "HA-1"));
}

#[tokio::test]
async fn a_moved_task_counts_as_opened_also_when_the_copy_does_not_catch_up() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let (core, _) = with_a_moved_task_after_the_copy(dir.path(), laptop).await;
    let wait = DirectMoveStep::WaitForCopy {
        id: came_from(&core),
        commit: CARRIED.to_owned(),
    };
    tokio::time::pause();

    let opened = asked(&core, wait).await;

    assert!(matches!(opened, DirectMoveAnswer::Opened { .. }));
}

fn settling(id: TaskId, commit: &str) -> [DirectMoveStep; 2] {
    [
        DirectMoveStep::Settle {
            id,
            commit: commit.to_owned(),
        },
        DirectMoveStep::WaitForCopy {
            id,
            commit: commit.to_owned(),
        },
    ]
}

async fn restarted_after_take_over(core: Arc<Core>, laptop: DeviceId, number: i64) -> Arc<Core> {
    let heard = core
        .copies
        .answer(laptop, took_over(core.device_id, number))
        .await;
    assert!(matches!(heard, Ok(CopyAnswer::Stopped { there: Some(_) })));
    core.store.close().await;
    open_core(&core.data_dir, core.device_id)
}

async fn assert_arrival_refused(core: &Core, id: TaskId, by: &str) {
    for step in settling(id, CARRIED) {
        let refused = core.answer(CoreCommand::DirectMove(step)).await;
        let refused = refused.err().unwrap().message;
        assert!(
            refused.starts_with(&format!("{by} took over the work of")),
            "{refused}"
        );
        assert!(!refused.contains("stopped"), "{refused}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_task_in_any_record_set_aside_never_counts_as_not_opened() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let (core, _) = with_a_moved_task_after_the_copy(dir.path(), laptop).await;
    let id = came_from(&core);
    let record = dir.path().join("set-aside/1/crewdeck.db");

    let core = restarted_after_take_over(core, laptop, 1).await;
    let before = std::fs::read(&record).unwrap();
    assert_arrival_refused(&core, id, "laptop").await;
    core.answer(CoreCommand::CloseTakenOver).await.unwrap();
    assert_arrival_refused(&core, id, "another computer").await;

    let core = restarted_after_take_over(core, laptop, 2).await;
    assert_arrival_refused(&core, id, "another computer").await;
    assert!(std::fs::read(&record).unwrap() == before);
    let files = std::fs::read_dir(record.parent().unwrap()).unwrap();
    assert_eq!(files.count(), 1);

    let never_arrived = TaskId::new();
    for step in settling(never_arrived, CARRIED) {
        assert_eq!(asked(&core, step).await, DirectMoveAnswer::NotOpened);
    }
    std::fs::write(&record, "not a database").unwrap();
    assert_arrival_refused(&core, never_arrived, "another computer").await;
}

async fn take_over_from_mac_mini(store: &Store) -> ComputerId {
    let writer = store.writer();
    let name = "mac-mini".to_owned();
    let computer = writer
        .add_computer(name.clone(), name.clone())
        .await
        .unwrap();
    writer.keep_copy_of(computer.id).await.unwrap();
    writer.record_take_over(computer.id, 1, name).await.unwrap();
    computer.id
}

async fn left_out(core: &Core, laptop: DeviceId) -> Vec<String> {
    match core.copies.answer(laptop, start(None)).await.unwrap() {
        CopyAnswer::Plan { plan } => plan.left_out,
        _ => panic!("no plan"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_names_work_that_was_taken_over_until_its_row_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let laptop = DeviceId::new();
    let core = open_core(dir.path(), DeviceId::new());
    let writer = core.store.writer();
    let plain = writer.add_computer("box".to_owned(), "box".to_owned());
    writer.keep_copy_of(plain.await.unwrap().id).await.unwrap();
    assert_eq!(left_out(&core, laptop).await, Vec::<String>::new());

    let taken = take_over_from_mac_mini(&core.store).await;
    assert_eq!(
        left_out(&core, laptop).await,
        ["The work of mac-mini (taken over) is not in the copy"]
    );

    writer.remove_computer(taken).await.unwrap();
    assert_eq!(left_out(&core, laptop).await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn work_that_was_taken_over_earlier_is_named_as_never_copied() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, device_id) = (DeviceId::new(), DeviceId::new());
    let core = open_core(dir.path(), device_id);
    take_over_from_mac_mini(&core.store).await;

    let heard = core.copies.answer(laptop, took_over(device_id, 1)).await;
    let Ok(CopyAnswer::Stopped { there: Some(there) }) = heard else {
        panic!("not stopped");
    };
    let [missed] = there.missed.as_slice() else {
        panic!("{:?}", there.missed);
    };
    assert!(
        missed.text.contains("mac-mini (taken over)") && missed.text.contains("folder taken-over"),
        "{missed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_computer_says_what_happens_to_work_that_it_took_over_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, device_id) = (DeviceId::new(), DeviceId::new());
    let core = open_core(dir.path(), device_id);
    let taken = take_over_from_mac_mini(&core.store).await;
    let earlier_work = async |core: &Core| core.copies.view().await.unwrap().earlier_work;
    assert_eq!(earlier_work(&core).await, None);

    let heard = core.copies.answer(laptop, took_over(device_id, 1)).await;
    assert!(matches!(heard, Ok(CopyAnswer::Stopped { there: Some(_) })));
    let closed = earlier_work(&core).await.unwrap();
    assert!(
        closed.starts_with("The work of mac-mini (taken over) can no longer be finished")
            && closed.contains("folder taken-over"),
        "{closed}"
    );
    let remote_access = RemoteAccess::only_from(dir.path().join("policy.json"));
    let setup = SshSetup::of_this_computer(dir.path(), remote_access);
    let _computers = Computers::new(&core, setup);
    let open = earlier_work(&core).await.unwrap();
    assert!(
        open.starts_with("Finish the work of mac-mini (taken over) before you start crewdeck")
            && open.contains("folder taken-over"),
        "{open}"
    );
    core.store.writer().remove_computer(taken).await.unwrap();
    assert_eq!(earlier_work(&core).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_higher_number_stops_this_computer_and_its_record_is_kept_aside() {
    let dir = tempfile::tempdir().unwrap();
    let (laptop, device_id) = (DeviceId::new(), DeviceId::new());
    let core = open_core(dir.path(), device_id);
    core.answer(direction("only known here")).await.unwrap();

    let other = core
        .copies
        .answer(laptop, took_over(DeviceId::new(), 1))
        .await;
    assert!(matches!(other, Ok(CopyAnswer::OtherComputer)));
    assert!(core.store.before_leaving().await.is_ok());
    let old = core.copies.answer(laptop, took_over(device_id, 0)).await;
    assert!(matches!(old, Ok(CopyAnswer::Stopped { there: None })));
    assert!(!core.copies.is_stopped());

    let heard = core.copies.answer(laptop, took_over(device_id, 1)).await;
    let Ok(CopyAnswer::Stopped { there: Some(there) }) = heard else {
        panic!("not stopped");
    };
    assert_eq!((there.number, there.by.as_str()), (1, "laptop"));
    assert!(core.store.before_leaving().await.is_err());
    assert!(core.answer(direction("too late")).await.is_err());
    assert!(core.answer(CoreCommand::Directions).await.is_ok());
    let (id, commit) = (TaskId::new(), "a".repeat(40));
    for step in [
        DirectMoveStep::Look { task_id: id },
        DirectMoveStep::Places {
            base: "main".to_owned(),
            fork: commit.clone(),
        },
        DirectMoveStep::Open {
            id,
            commit: commit.clone(),
            project_id: ProjectId::new(),
        },
    ] {
        let refused = core.answer(CoreCommand::DirectMove(step)).await;
        let refused = refused.err().unwrap().message;
        assert!(refused.contains("laptop took over"), "{refused}");
    }
    for step in [
        DirectMoveStep::Settle {
            id,
            commit: commit.clone(),
        },
        DirectMoveStep::WaitForCopy {
            id,
            commit: commit.clone(),
        },
    ] {
        let refused = core.answer(CoreCommand::DirectMove(step)).await;
        let refused = refused.err().unwrap().message;
        assert!(
            refused.contains("cannot say who has this task"),
            "{refused}"
        );
    }
    core.store.close().await;
    drop(core);

    let core = open_core(dir.path(), device_id);
    for step in settling(id, &commit) {
        assert_eq!(asked(&core, step).await, DirectMoveAnswer::NotOpened);
    }
    let Ok(CoreReply::Done {
        answer: CoreAnswer::Directions(directions),
    }) = core
        .carry_out(numbered(device_id, CoreCommand::Directions))
        .await
    else {
        panic!("no directions");
    };
    assert!(directions.is_empty());
    let reader = core.store.reader().unwrap();
    assert_eq!(reader.take_over_number().unwrap(), 1);
    assert!(reader.settings().unwrap().let_computers_in);
    let report: TakenOver = core.copies.view().await.unwrap().taken_over.unwrap();
    assert!(!report.stopped);
    let aside = Path::new(&report.folder.unwrap()).join("crewdeck.db");
    let aside = Store::open(aside).unwrap();
    assert_eq!(aside.reader().unwrap().directions().unwrap().len(), 1);

    let Ok(CoreAnswer::Copies(copies)) = core.answer(CoreCommand::CloseTakenOver).await else {
        panic!("not closed");
    };
    assert_eq!(copies.taken_over, None);
    let again = core.copies.answer(laptop, took_over(device_id, 1)).await;
    assert!(matches!(again, Ok(CopyAnswer::Stopped { there: None })));
    assert!(core.store.before_leaving().await.is_ok());
}

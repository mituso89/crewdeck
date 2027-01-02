#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crewdeck_core::Host;
use crewdeck_store::RequestStart;
use crewdeck_types::{
    AddDirection, AddProject, AnswerCard, AnswerWithProof, AppSwitch, CardId, CoreAnswer,
    CoreCommand, CoreReply, CreateReminder, DeviceId, LetPhoneIn, MoveTask, NotificationProblem,
    OpenMovedTask, PhoneProof, PhoneRights, ProjectId, PushService, ReminderId, SavePushKey,
    ScheduleId, SecretText, SetAppSwitch, SetCrewLimits, SetMergeByItself, SetTicketWatch,
    SubmitText, TaskId,
};

#[path = "support/core.rs"]
mod core;
#[path = "requests/legacy_key.rs"]
mod legacy_key;
#[path = "support/requests.rs"]
mod numbered_requests;

use core::open_core;
use numbered_requests::numbered;

#[derive(Default)]
struct CountingHost(AtomicUsize);

impl Host for CountingHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn direction(text: &str) -> CoreCommand {
    CoreCommand::AddDirection(AddDirection {
        project_id: None,
        text: text.to_owned(),
    })
}

fn directions(answer: CoreAnswer) -> Vec<String> {
    let CoreAnswer::Directions(list) = answer else {
        panic!("the answer is not the directions");
    };
    list.into_iter().map(|direction| direction.text).collect()
}

#[tokio::test]
async fn a_repeated_number_is_not_carried_out_again_and_answers_with_what_is_true_now() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let laptop = DeviceId::new();
    let request = numbered(laptop, direction("write tests first"));

    let first = core.carry_out(request.clone()).await.unwrap();
    let CoreReply::Done { answer } = first else {
        panic!("the first request was not carried out");
    };
    assert_eq!(directions(answer), ["write tests first"]);

    core.answer(direction("use spaces")).await.unwrap();
    let again = core.carry_out(request.clone()).await.unwrap();
    let CoreReply::AlreadyDone { now } = again else {
        panic!("the repeat was not seen");
    };
    assert_eq!(directions(now), ["write tests first", "use spaces"]);

    let mut other_device = request;
    other_device.device_id = DeviceId::new();
    let refused = core.carry_out(other_device).await.err().unwrap();
    assert_eq!(
        refused.message,
        "this direction is already kept for all projects"
    );
    core.store.close().await;
}

#[tokio::test]
async fn a_refused_request_gives_its_number_back_so_a_repeat_tries_again() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let CoreAnswer::Directions(list) = core.answer(direction("use spaces")).await.unwrap() else {
        panic!("the answer is not the directions");
    };
    let request = numbered(DeviceId::new(), direction("use spaces"));
    assert!(core.carry_out(request.clone()).await.is_err());
    let delete = CoreCommand::DeleteDirection {
        direction_id: list[0].id,
    };
    core.answer(delete).await.unwrap();
    assert!(matches!(
        core.carry_out(request).await.unwrap(),
        CoreReply::Done { .. }
    ));
    core.store.close().await;
}

#[tokio::test]
async fn a_number_left_open_by_a_crash_is_never_carried_out_again() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let request = numbered(DeviceId::new(), direction("use spaces"));
    let started = core
        .store
        .writer()
        .start_request(request.device_id, request.id)
        .await
        .unwrap();
    assert_eq!(started, RequestStart::New);
    core.store.close().await;
    drop(core);

    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let CoreReply::Unfinished { now } = core.carry_out(request).await.unwrap() else {
        panic!("the open number was not reported");
    };
    assert!(directions(now).is_empty());
    core.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_same_number_sent_many_times_at_once_is_carried_out_once() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let project = core
        .store
        .writer()
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let command = CoreCommand::SubmitText(SubmitText {
        project_id: project.id,
        text: "only once".to_owned(),
        attachments: Vec::new(),
    });
    let request = numbered(DeviceId::new(), command);
    let sent: Vec<_> = (0..8)
        .map(|_| {
            let core = Arc::clone(&core);
            let request = request.clone();
            tokio::spawn(async move { core.carry_out(request).await.unwrap() })
        })
        .collect();
    let mut done = 0;
    for reply in sent {
        match reply.await.unwrap() {
            CoreReply::Done { .. } => done += 1,
            CoreReply::AlreadyDone {
                now: CoreAnswer::Conversation(conversation),
            } => assert_eq!(conversation.messages.len(), 1),
            _ => panic!("a repeat got another reply"),
        }
    }
    assert_eq!(done, 1);
    core.store.close().await;
}

#[tokio::test]
async fn a_read_is_always_answered_and_uses_no_number() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let request = numbered(DeviceId::new(), CoreCommand::Settings);
    for _ in 0..2 {
        assert!(matches!(
            core.carry_out(request.clone()).await.unwrap(),
            CoreReply::Done {
                answer: CoreAnswer::Settings(_)
            }
        ));
    }
    let start = core
        .store
        .writer()
        .start_request(request.device_id, request.id)
        .await
        .unwrap();
    assert_eq!(start, RequestStart::New);
    core.store.close().await;
}

#[tokio::test]
async fn the_snapshot_lists_tasks_without_briefs_and_the_record_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let writer = core.store.writer();
    let project = writer
        .create_project("demo", dir.path().to_string_lossy().into_owned())
        .await
        .unwrap();
    let task = writer
        .create_task(project.id, "Fix it", "a long brief")
        .await
        .unwrap();
    let answer = core.answer(CoreCommand::Snapshot).await.unwrap();
    let sent = serde_json::to_string(&answer).unwrap();
    assert!(sent.contains("Fix it") && !sent.contains("a long brief"));
    let command = CoreCommand::TaskRecord { task_id: task.id };
    let CoreAnswer::TaskRecord(record) = core.answer(command).await.unwrap() else {
        panic!("the answer is not a task record");
    };
    assert_eq!(record.task.brief, "a long brief");
    core.store.close().await;
}

#[tokio::test]
async fn the_let_in_switch_is_off_until_it_is_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let reader = core.store.reader().unwrap();
    let refused = crewdeck_core::require_computers_let_in(&reader).unwrap_err();
    assert!(refused.message.contains("Let my other computers in"));
    let CoreAnswer::Settings(settings) = core.answer(CoreCommand::Settings).await.unwrap() else {
        panic!("the answer is not the settings");
    };
    assert!(!settings.let_computers_in);

    let turn_on = CoreCommand::SetAppSwitch(SetAppSwitch {
        switch: AppSwitch::LetComputersIn,
        on: true,
    });
    let CoreAnswer::Settings(settings) = core.answer(turn_on).await.unwrap() else {
        panic!("the answer is not the settings");
    };
    assert!(settings.let_computers_in);
    crewdeck_core::require_computers_let_in(&reader).unwrap();
    core.store.close().await;
}

#[tokio::test]
async fn a_policy_stops_moves_phones_and_the_let_in_switch_but_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("policy.json"),
        r#"{ "remoteAccess": false }"#,
    )
    .unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let let_in = |on| {
        CoreCommand::SetAppSwitch(SetAppSwitch {
            switch: AppSwitch::LetComputersIn,
            on,
        })
    };
    let task_id = TaskId::new();
    for command in [
        CoreCommand::MovePreview { task_id },
        CoreCommand::MoveTask(MoveTask {
            task_id,
            version: None,
        }),
        CoreCommand::MovedTasks,
        CoreCommand::OpenMovedTask(OpenMovedTask {
            project_id: ProjectId::new(),
            id: task_id,
        }),
        CoreCommand::AddPhone,
        CoreCommand::LetPhoneIn(LetPhoneIn {
            device_id: DeviceId::new(),
            rights: PhoneRights::Look,
        }),
        CoreCommand::SendTestNotification {
            device_id: DeviceId::new(),
        },
        let_in(true),
    ] {
        let kind = format!("{command:?}");
        let message = core.answer(command).await.err().unwrap().message;
        assert!(
            message.starts_with("remote access is turned off on this computer by "),
            "{kind}: {message}"
        );
    }
    core.answer(let_in(false)).await.unwrap();
    core.answer(CoreCommand::Snapshot).await.unwrap();
    core.store.close().await;
}

#[tokio::test]
async fn adding_a_project_settles_the_assistant_even_when_the_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(CountingHost::default());
    let core = open_core(dir.path(), Arc::<CountingHost>::clone(&host));
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let add = || {
        CoreCommand::AddProject(AddProject {
            path: repo.to_string_lossy().into_owned(),
        })
    };
    assert!(core.answer(add()).await.is_err());
    assert_eq!(host.0.load(Ordering::SeqCst), 1);
    let init = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(&repo)
        .status()
        .unwrap();
    assert!(init.success());
    let CoreAnswer::Settings(settings) = core.answer(add()).await.unwrap() else {
        panic!("the answer is not the settings");
    };
    assert_eq!(settings.projects.len(), 1);
    assert_eq!(host.0.load(Ordering::SeqCst), 2);
    core.store.close().await;
}

#[tokio::test]
async fn an_unknown_task_or_schedule_is_refused_in_plain_words() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    let task_id = TaskId::new();
    let schedule_id = ScheduleId::new();
    for (command, words) in [
        (
            CoreCommand::TaskRecord { task_id },
            format!("task {task_id} not found"),
        ),
        (
            CoreCommand::DeleteSchedule { schedule_id },
            format!("schedule {schedule_id} not found"),
        ),
    ] {
        let refused = core.answer(command).await.err().unwrap();
        assert_eq!(refused.message, words);
    }
    core.store.close().await;
}

fn commands_without_work_behind_them() -> Vec<CoreCommand> {
    let device_id = DeviceId::new();
    let project_id = ProjectId::new();
    vec![
        CoreCommand::AnswerWithProof(AnswerWithProof {
            answer: AnswerCard {
                card_id: CardId::new(),
                option_id: Some("merge".to_owned()),
                note: None,
            },
            proof: PhoneProof {
                signed_at_ms: 1,
                signature: "c2lnbmVk".to_owned(),
            },
        }),
        CoreCommand::Phones,
        CoreCommand::AddPhone,
        CoreCommand::LetPhoneIn(LetPhoneIn {
            device_id,
            rights: PhoneRights::Act,
        }),
        CoreCommand::RemovePhone { device_id },
        CoreCommand::SavePushKey(SavePushKey::Google {
            service_account: SecretText::new("{}".to_owned()),
        }),
        CoreCommand::RemovePushKey {
            push_service: PushService::Apple,
        },
        CoreCommand::SendTestNotification { device_id },
        CoreCommand::SetAppSwitch(SetAppSwitch {
            switch: AppSwitch::HideTitlesOnPhones,
            on: true,
        }),
        CoreCommand::SetCrewLimits(SetCrewLimits {
            crewmates: 2,
            memory_floor_mb: 1024,
        }),
        CoreCommand::SetMergeByItself(SetMergeByItself {
            project_id,
            on: true,
        }),
        CoreCommand::Reminders,
        CoreCommand::CreateReminder(CreateReminder {
            project_id,
            text: "call them".to_owned(),
            remind_at_ms: 1,
        }),
        CoreCommand::DeleteReminder {
            reminder_id: ReminderId::new(),
        },
        CoreCommand::SetTicketWatch(SetTicketWatch {
            project_id,
            on: true,
        }),
    ]
}

#[tokio::test]
async fn a_request_without_work_behind_it_is_refused_in_plain_words_and_keeps_no_number() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::<CountingHost>::default());
    for command in commands_without_work_behind_them() {
        let kind = format!("{command:?}");
        let request = numbered(DeviceId::new(), command);
        let refused = core.carry_out(request.clone()).await.err().unwrap();
        assert_eq!(
            refused.message, "this version of crewdeck cannot do this yet",
            "{kind}"
        );
        let start = core
            .store
            .writer()
            .start_request(request.device_id, request.id)
            .await
            .unwrap();
        assert_eq!(start, RequestStart::New, "{kind}");
    }
    core.store.close().await;
}

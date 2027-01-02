#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewdeck_core::{CONTROL_FILE, CopyAsk, DoorKeeper, Host, LinkAsk, LinkRefusal, LinkResult};
use crewdeck_types::{
    AddDirection, CommandError, CoreAnswer, CoreCommand, CoreReply, DeviceId, NotificationProblem,
    UpdateStep, UpdateView,
};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING};
use reqwest::{Response, StatusCode};

#[path = "support/core.rs"]
mod core;
#[path = "support/door.rs"]
mod door;
#[path = "support/requests.rs"]
mod numbered_requests;

use core::open_core;
use door::{QuietHost, control, open_door, post, send};
use numbered_requests::numbered;

struct HostWithUpdater(AtomicBool);

impl Host for HostWithUpdater {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}

    fn update(&self, start: bool) -> Option<UpdateView> {
        self.0.fetch_or(start, Ordering::SeqCst);
        Some(UpdateView {
            version: "0.7.0".to_owned(),
            block: None,
            step: UpdateStep::Checking,
        })
    }
}

const PATIENCE: Duration = Duration::from_secs(20);

async fn refusal(response: Response) -> (StatusCode, String) {
    let status = response.status();
    let error: CommandError = response.json().await.unwrap();
    (status, error.message)
}

#[tokio::test]
async fn the_door_answers_its_own_computer_and_only_with_the_right_token() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    assert_eq!(control.device_id, here);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = std::fs::metadata(dir.path().join(CONTROL_FILE)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
    let request = numbered(
        here,
        CoreCommand::AddDirection(AddDirection {
            project_id: None,
            text: "use spaces".to_owned(),
        }),
    );
    let (status, message) = refusal(send(&control, "wrong", &request).await).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(message, "unauthorized");
    assert!(
        core.store
            .reader()
            .unwrap()
            .directions()
            .unwrap()
            .is_empty()
    );

    let reply: CoreReply = send(&control, &control.token, &request)
        .await
        .json()
        .await
        .unwrap();
    assert!(matches!(
        reply,
        CoreReply::Done { answer: CoreAnswer::Directions(list) } if list.len() == 1
    ));
    door.close().await;
    assert!(!dir.path().join(CONTROL_FILE).exists());
    core.store.close().await;
}

#[tokio::test]
async fn another_computer_is_refused_until_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let request = numbered(DeviceId::new(), CoreCommand::Snapshot);
    let (status, message) = refusal(send(&control, &control.token, &request).await).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        message,
        "this computer does not let other computers in; on that computer, turn on Let my other computers in under Settings > Computers, or run crewdeck-cli let-computers-in on"
    );
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let answered = send(&control, &control.token, &request).await;
    assert_eq!(answered.status(), StatusCode::OK);
    core.store
        .writer()
        .set_let_computers_in(false)
        .await
        .unwrap();
    let refused = send(&control, &control.token, &request).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn a_connected_computer_gets_answers_only_while_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let wrong = post(&control, "/link", "wrong", &LinkAsk::About).await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    for let_in in [false, true, false] {
        core.store
            .writer()
            .set_let_computers_in(let_in)
            .await
            .unwrap();
        let snapshot = Box::new(numbered(DeviceId::new(), CoreCommand::Snapshot));
        for ask in [
            LinkAsk::About,
            LinkAsk::Changed { after: None },
            LinkAsk::Request { request: snapshot },
            LinkAsk::Update { start: false },
            LinkAsk::Copy {
                from: DeviceId::new(),
                ask: Box::new(CopyAsk::NoCopy),
            },
        ] {
            let answer: LinkResult = post(&control, "/link", &control.token, &ask)
                .await
                .json()
                .await
                .unwrap();
            match answer {
                LinkResult::Refused { reason, message } => {
                    assert!(!let_in);
                    assert_eq!(reason, LinkRefusal::TurnedOff);
                    assert!(
                        message.contains("does not let other computers in"),
                        "{message}"
                    );
                }
                LinkResult::About { .. } => assert!(let_in && ask == LinkAsk::About),
                LinkResult::Changed { .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Changed { .. }));
                }
                LinkResult::Reply { .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Request { .. }));
                }
                LinkResult::Update { app, .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Update { .. }));
                    assert_eq!(app, None);
                }
                LinkResult::Copy { .. } => {
                    assert!(let_in && matches!(ask, LinkAsk::Copy { .. }));
                }
                LinkResult::NotDone { error } => panic!("{error:?}"),
            }
        }
    }
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn a_policy_keeps_other_computers_out_also_while_the_switch_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let theirs = numbered(DeviceId::new(), CoreCommand::Snapshot);
    for (policy, allowed) in [
        (r#"{ "remoteAccess": false }"#, false),
        ("not a policy", false),
        (r#"{ "remoteAccess": true }"#, true),
    ] {
        std::fs::write(dir.path().join("policy.json"), policy).unwrap();
        let response = send(&control, &control.token, &theirs).await;
        assert_eq!(response.status() == StatusCode::OK, allowed, "{policy}");
        if !allowed {
            let (status, message) = refusal(response).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(message.contains("turned off on this computer"), "{message}");
        }
        for ask in [
            LinkAsk::About,
            LinkAsk::Changed { after: None },
            LinkAsk::Request {
                request: Box::new(theirs.clone()),
            },
            LinkAsk::Update { start: true },
        ] {
            let answer: LinkResult = post(&control, "/link", &control.token, &ask)
                .await
                .json()
                .await
                .unwrap();
            let refused = matches!(
                answer,
                LinkResult::Refused {
                    reason: LinkRefusal::OffByPolicy,
                    ..
                }
            );
            assert_eq!(refused, !allowed, "{policy}");
        }
        let own = numbered(here, CoreCommand::Snapshot);
        let answered = send(&control, &control.token, &own).await;
        assert_eq!(answered.status(), StatusCode::OK);
    }
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn only_a_connected_computer_that_is_let_in_starts_the_update_of_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(HostWithUpdater(AtomicBool::new(false)));
    let core = open_core(dir.path(), Arc::clone(&host) as Arc<dyn Host>);
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    for (let_in, start, started) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        core.store
            .writer()
            .set_let_computers_in(let_in)
            .await
            .unwrap();
        let ask = LinkAsk::Update { start };
        let answer: LinkResult = post(&control, "/link", &control.token, &ask)
            .await
            .json()
            .await
            .unwrap();
        assert_eq!(
            matches!(answer, LinkResult::Update { app: Some(_), .. }),
            let_in
        );
        assert_eq!(host.0.load(Ordering::SeqCst), started);
    }
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn a_request_that_cannot_be_read_is_refused_with_words() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let door = open_door(&core, DeviceId::new()).await;
    let control = control(dir.path());
    let response = reqwest::Client::new()
        .post(format!("{}/request", control.url))
        .bearer_auth(&control.token)
        .json(&serde_json::json!({"command": {"kind": "doSomethingElse"}}))
        .send()
        .await
        .unwrap();
    let (status, message) = refusal(response).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!message.is_empty());
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn answers_are_compressed_for_a_caller_that_can_read_that() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let here = DeviceId::new();
    let door = open_door(&core, here).await;
    let control = control(dir.path());
    let response = reqwest::Client::builder()
        .no_gzip()
        .build()
        .unwrap()
        .post(format!("{}/request", control.url))
        .bearer_auth(&control.token)
        .header(ACCEPT_ENCODING, "gzip")
        .json(&numbered(here, CoreCommand::Settings))
        .send()
        .await
        .unwrap();
    assert_eq!(response.headers()[CONTENT_ENCODING], "gzip");
    assert!(response.bytes().await.unwrap().starts_with(&[0x1f, 0x8b]));
    door.close().await;
    core.store.close().await;
}

#[tokio::test]
async fn the_app_door_follows_the_switch() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(CONTROL_FILE);
    std::fs::write(&file, "left by a crash").unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    let keeper = DoorKeeper::start(Arc::clone(&core), DeviceId::new());
    let is_open = async |open: bool| {
        tokio::time::timeout(PATIENCE, async {
            while file.exists() != open {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    };
    is_open(false).await;
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    is_open(true).await;
    let opened = control(dir.path());
    core.store.writer().set_stay_awake(false).await.unwrap();
    core.store
        .writer()
        .set_let_computers_in(false)
        .await
        .unwrap();
    is_open(false).await;
    let ping = reqwest::get(format!("{}/ping", opened.url)).await;
    assert!(ping.is_err());
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    is_open(true).await;
    assert_ne!(control(dir.path()).token, opened.token);
    keeper.stop().await;
    assert!(!file.exists());
    core.store.close().await;
}

#[tokio::test]
async fn the_app_door_follows_the_policy() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(CONTROL_FILE);
    let policy = dir.path().join("policy.json");
    std::fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    let core = open_core(dir.path(), Arc::new(QuietHost));
    core.store
        .writer()
        .set_let_computers_in(true)
        .await
        .unwrap();
    let keeper = DoorKeeper::start(Arc::clone(&core), DeviceId::new());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!file.exists());
    let is_open = async |open: bool| {
        tokio::time::timeout(PATIENCE, async {
            while file.exists() != open {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    };
    std::fs::remove_file(&policy).unwrap();
    is_open(true).await;
    std::fs::write(&policy, r#"{ "remoteAccess": false }"#).unwrap();
    is_open(false).await;
    keeper.stop().await;
    core.store.close().await;
}

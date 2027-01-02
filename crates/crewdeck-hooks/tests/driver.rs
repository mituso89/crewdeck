#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::time::Duration;

use crewdeck_forge::HostWords;
use crewdeck_hooks::{SigningKey, signing_key_link};
use crewdeck_store::{
    BatchTask, HOOK_FAILURES_BEFORE_PAUSE, HOOK_RUNS_BEFORE_PAUSE, LocalMergeDetails, NewHook,
    NewMergeBatch, PullRequestCardDetails, Writer,
};
use crewdeck_types::{
    CardShape, CheckCommand, CheckResult, CommitIntoTarget, DecisionOption, FinishMode, HookEvent,
    HookKind, KeySource, PULL_REQUEST_CLOSED_REASON, PULL_REQUEST_MERGED_REASON, PullRequestNeed,
    SessionRole, SessionState, TaskEventKind, TaskId, TaskState,
};
use serde_json::{Value, json};

use support::{Fixture, START_MS, Service};

const MINUTE_MS: i64 = 60_000;
const URL: &str = "https://github.com/me/free-qr/pull/8";

fn decision() -> CardShape {
    CardShape::Decision {
        options: vec![DecisionOption {
            id: "yes".to_owned(),
            label: "Yes".to_owned(),
            recommended: false,
        }],
        answer: None,
        expired_at_ms: None,
    }
}

fn merge_card(
    head: &str,
    need: Option<PullRequestNeed>,
    checks: &[&str],
) -> PullRequestCardDetails {
    PullRequestCardDetails {
        url: URL.to_owned(),
        head: head.to_owned(),
        base: "main".to_owned(),
        base_head: None,
        checks: checks.iter().map(|check| (*check).to_owned()).collect(),
        task_head: head.to_owned(),
        ended: None,
        need,
    }
}

async fn show_merge_card(fixture: &Fixture, details: PullRequestCardDetails) {
    show_merge_card_by(&fixture.store.writer(), fixture, details).await;
}

async fn show_merge_card_by(writer: &Writer, fixture: &Fixture, details: PullRequestCardDetails) {
    writer
        .emit_pull_request_merge_card(
            fixture.task.id,
            "Merge \"Add dark mode\"?",
            "<p>private body</p>",
            decision(),
            details,
            None,
        )
        .await
        .unwrap();
}

async fn settle(fixture: &Fixture, to: TaskState, reason: &str) {
    fixture
        .store
        .writer()
        .settle_task(
            fixture.task.id,
            to,
            reason.to_owned(),
            "Receipt".to_owned(),
            "done".to_owned(),
        )
        .await
        .unwrap();
}

fn short(message: &Value) -> Value {
    let data = &message["data"];
    json!([
        message["type"],
        data["card"]["title"],
        data["check"],
        data["result"],
        data["url"]
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_webhook_gets_a_signed_message_with_short_facts() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    let hook = fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CardWaiting],
            &service.address,
        )
        .await;
    let driver = fixture.driver();
    let title = format!("Keep {}/src?", fixture.project.repo_path);
    let writer = fixture.store.writer();
    writer
        .emit_card(fixture.task.id, title, "<p>private body</p>", decision())
        .await
        .unwrap();

    let received = service.next().await;
    assert_eq!(received.path, "/hooks/top-secret");
    assert_eq!(received.headers["content-type"], "application/json");
    assert_eq!(
        received.json(),
        json!({
            "type": "card.waiting",
            "timestamp": "2026-12-27T15:04:05Z",
            "data": {
                "project": "free qr",
                "task": "FQ-1",
                "title": "Add dark mode",
                "card": {"kind": "decision", "title": "Keep [removed]"},
            }
        })
    );
    let run = fixture.run_that(|run| run.succeeded.is_some()).await;
    assert_eq!(
        (run.succeeded, run.tries, run.detail),
        (Some(true), 1, None)
    );
    assert_eq!(received.headers["webhook-id"], run.id.to_string());
    let link = signing_key_link(&hook.key.unwrap());
    let key = SigningKey::parse(&fixture.keys.key(&link).await.unwrap()).unwrap();
    let signed = key.sign(run.id, START_MS / 1_000, &received.body).unwrap();
    for (name, value) in signed.pairs() {
        assert_eq!(received.headers[name], value);
    }
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slack_and_teams_get_their_own_form_without_a_signature() {
    for (kind, field) in [(HookKind::Slack, "text"), (HookKind::Teams, "attachments")] {
        let fixture = Fixture::new().await;
        let mut service = Service::answering(&[]).await;
        fixture
            .webhook(kind, &[HookEvent::TaskStarted], &service.address)
            .await;
        let driver = fixture.driver();
        fixture.start_session(SessionRole::Builder).await;
        let received = service.next().await;
        assert!(!received.json()[field].is_null(), "{}", received.body);
        assert!(received.body.contains("FQ-1"), "{}", received.body);
        assert!(!received.headers.contains_key("webhook-signature"));
        driver.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_message_is_tried_three_times_with_the_same_id() {
    let fixture = Fixture::new().await;
    let mut service =
        Service::answering(&["500 Oops", "302 Found\r\nlocation: /elsewhere", "503 Busy"]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::TaskStarted],
            &service.address,
        )
        .await;
    let driver = fixture.driver();
    fixture.start_session(SessionRole::Builder).await;

    let mut ids = Vec::new();
    for (tries, wait, reason) in [
        (1, MINUTE_MS, "the service answered 500"),
        (2, 10 * MINUTE_MS, "does not follow redirects"),
    ] {
        ids.push(service.next().await.headers["webhook-id"].clone());
        let run = fixture
            .run_that(|run| run.tries == tries && run.next_try_at_ms.is_some())
            .await;
        let next = fixture.clock.now_ms() + wait;
        assert_eq!(run.next_try_at_ms, Some(next));
        assert!(run.detail.unwrap().contains(reason));
        fixture.clock.advance_to(next - 1);
        service.nothing_more();
        fixture.clock.advance_to(next);
    }
    let last = service.next().await;
    assert_eq!(last.path, "/hooks/top-secret");
    ids.push(last.headers["webhook-id"].clone());
    let run = fixture.run_that(|run| run.succeeded.is_some()).await;
    assert_eq!((run.succeeded, run.tries), (Some(false), 3));
    assert!(ids.iter().all(|id| *id == run.id.to_string()), "{ids:?}");
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_was_on_its_way_in_a_crash_is_sent_again() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    let hook = fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::TaskStarted],
            &service.address,
        )
        .await;
    fixture.start_session(SessionRole::Builder).await;
    let reader = fixture.store.reader().unwrap();
    let events = reader.events(fixture.task.id).unwrap();
    let started = events
        .iter()
        .find(|event| matches!(event.kind, TaskEventKind::SessionRecorded { .. }))
        .unwrap()
        .seq;
    let through = events.last().unwrap().seq;
    let (_, after) = reader.hooks_behind().unwrap().remove(0);
    let writer = fixture.store.writer();
    let run = crewdeck_store::NewHookRun {
        task_id: fixture.task.id,
        event: HookEvent::TaskStarted,
        event_seq: started,
    };
    writer
        .queue_hook_runs(hook.id, after, through, vec![run])
        .await
        .unwrap();
    let id = fixture.runs()[0].id;
    assert_eq!(writer.start_hook_run(id).await.unwrap(), Some(1));

    let driver = fixture.driver();
    assert_eq!(service.next().await.headers["webhook-id"], id.to_string());
    let run = fixture.run_that(|run| run.succeeded.is_some()).await;
    assert_eq!((run.id, run.succeeded, run.tries), (id, Some(true), 2));
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_cannot_be_reached_never_shows_its_address() {
    let fixture = Fixture::new().await;
    let gone = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = gone.local_addr().unwrap().port();
    drop(gone);
    fixture
        .webhook(
            HookKind::Slack,
            &[HookEvent::TaskStarted],
            &format!("http://127.0.0.1:{port}/hooks/top-secret"),
        )
        .await;
    let driver = fixture.driver();
    fixture.start_session(SessionRole::Builder).await;
    let detail = fixture.run_that(|run| run.detail.is_some()).await.detail;
    let detail = detail.unwrap();
    assert!(detail.contains("could not be reached"), "{detail}");
    assert!(!detail.contains("top-secret"), "{detail}");
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_pull_request_story_sends_each_fact_once() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(HookKind::Webhook, &HookEvent::ALL, &service.address)
        .await;
    let driver = fixture.driver();
    let writer = fixture.store.writer();
    let task_id = fixture.task.id;

    let session = fixture.start_session(SessionRole::Builder).await;
    writer
        .emit_card(task_id, "Only a note", "body", CardShape::Note)
        .await
        .unwrap();
    for head in ["head-1", "head-2"] {
        writer
            .record_pull_request_opened(task_id, URL, head, 8, "crewdeck/work")
            .await
            .unwrap();
    }
    let pending = ["lint: passed", "unit tests: pending"];
    show_merge_card(&fixture, merge_card("head-2", None, &pending)).await;
    for _ in 0..2 {
        let failed = merge_card(
            "head-2",
            Some(PullRequestNeed::FailedCheck),
            &["lint: passed", "unit tests: failed"],
        );
        show_merge_card(&fixture, failed).await;
        show_merge_card(&fixture, merge_card("head-2", None, &pending)).await;
    }
    show_merge_card(
        &fixture,
        merge_card(
            "head-2",
            Some(PullRequestNeed::Merge),
            &["lint: passed", "unit tests: passed"],
        ),
    )
    .await;
    writer
        .set_session_state(session.id, SessionState::Dead, Some("gone".to_owned()))
        .await
        .unwrap();
    settle(&fixture, TaskState::Done, PULL_REQUEST_MERGED_REASON).await;

    let title = "Merge \"Add dark mode\"?";
    let mut told = Vec::new();
    for _ in 0..7 {
        told.push(short(&service.next().await.json()));
    }
    assert_eq!(
        told,
        [
            json!(["task.started", null, null, null, null]),
            json!(["pull_request.opened", null, null, null, URL]),
            json!(["card.waiting", title, null, null, URL]),
            json!(["check.failed", null, "unit tests", null, URL]),
            json!(["card.waiting", title, null, null, URL]),
            json!(["crewmate.stopped", null, null, null, null]),
            json!(["task.finished", null, null, "merged", URL]),
        ]
    );
    fixture
        .run_that(|run| run.event == HookEvent::TaskFinished && run.succeeded.is_some())
        .await;
    assert_eq!(fixture.runs().len(), 7);
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_check_is_told_once_for_a_commit_whatever_else_blocks_the_merge() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CheckFailed],
            &service.address,
        )
        .await;
    let driver = fixture.driver();
    let draft = Some(PullRequestNeed::Attention);
    let conflict = Some(PullRequestNeed::Conflict);
    let failed = Some(PullRequestNeed::FailedCheck);
    for (head, need, checks) in [
        ("head-1", draft, ["lint: pending", "unit tests: pending"]),
        ("head-1", draft, ["lint: pending", "unit tests: failed"]),
        ("head-1", conflict, ["lint: pending", "unit tests: failed"]),
        ("head-1", failed, ["lint: failed", "unit tests: failed"]),
        ("head-2", conflict, ["lint: passed", "unit tests: failed"]),
        ("head-2", failed, ["lint: passed", "unit tests: failed"]),
    ] {
        show_merge_card(&fixture, merge_card(head, need, &checks)).await;
    }
    let mut told = Vec::new();
    for _ in 0..3 {
        told.push(service.next().await.json()["data"]["check"].clone());
    }
    assert_eq!(told, ["unit tests", "lint", "unit tests"]);
    fixture.all_events_read().await;
    assert_eq!(fixture.runs().len(), 3);
    driver.shutdown().await;
}

async fn require(fixture: &Fixture, words: &[&str]) {
    let words = words.iter().map(|word| (*word).to_owned()).collect();
    let command = CheckCommand::from_words(words).unwrap();
    let writer = fixture.store.writer();
    writer
        .add_project_check(fixture.project.id, command, 30)
        .await
        .unwrap();
}

fn into_main(fixture: &Fixture, base_head: &str, head: &str) -> CommitIntoTarget {
    CommitIntoTarget {
        project_id: fixture.project.id,
        base: "main".to_owned(),
        base_head: base_head.to_owned(),
        head: head.to_owned(),
    }
}

async fn run_required_checks(
    fixture: &Fixture,
    task_id: TaskId,
    base_head: &str,
    head: &str,
    failing: &[&str],
) {
    let change = into_main(fixture, base_head, head);
    let writer = fixture.store.writer();
    let (_, started) = writer.start_checks(task_id, change, true).await.unwrap();
    assert!(started);
    let reader = fixture.store.reader().unwrap();
    while let Some(next) = reader.next_waiting_check().unwrap() {
        let result = if failing.contains(&next.command.args().last().unwrap().as_str()) {
            CheckResult::Failed
        } else {
            CheckResult::Passed
        };
        assert!(writer.begin_check_run(next.id).await.unwrap());
        writer
            .end_check_run(next.id, result, "private output".to_owned())
            .await
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_required_check_is_told_once_for_a_commit_and_needs_no_pull_request() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CheckFailed],
            &service.address,
        )
        .await;
    require(&fixture, &["npm", "test"]).await;
    require(&fixture, &["npm", "run", "lint"]).await;
    let driver = fixture.driver();
    for (base_head, head, failing) in [
        ("base-1", "head-1", &[][..]),
        ("base-1", "head-2", &["test"]),
        ("base-1", "head-2", &["test"]),
        ("base-2", "head-2", &["test", "lint"]),
        ("base-2", "head-3", &["test"]),
    ] {
        run_required_checks(&fixture, fixture.task.id, base_head, head, failing).await;
    }
    let writer = fixture.store.writer();
    writer
        .record_pull_request_opened(fixture.task.id, URL, "head-3", 8, "crewdeck/work")
        .await
        .unwrap();
    run_required_checks(
        &fixture,
        fixture.task.id,
        "base-2",
        "head-4",
        &["test", "lint"],
    )
    .await;

    let mut told = Vec::new();
    for _ in 0..4 {
        let message = service.next().await.json();
        assert_eq!(message["type"], "check.failed");
        told.push(json!([
            message["data"]["check"],
            message["data"].get("url")
        ]));
    }
    assert_eq!(
        told,
        [
            json!(["npm test", null]),
            json!(["npm run lint", null]),
            json!(["npm test", null]),
            json!(["npm test, npm run lint", URL]),
        ]
    );
    fixture.all_events_read().await;
    assert_eq!(fixture.runs().len(), 4);
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_that_pass_alone_and_fail_together_send_only_the_shared_card() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    let events = [HookEvent::CardWaiting, HookEvent::CheckFailed];
    fixture
        .webhook(HookKind::Webhook, &events, &service.address)
        .await;
    require(&fixture, &["npm", "test"]).await;
    let driver = fixture.driver();
    let writer = fixture.store.writer();
    let first = fixture.task.id;
    let second = writer
        .create_task(fixture.project.id, "Add a logo", "")
        .await
        .unwrap()
        .id;
    let alone = [(first, "head-1"), (second, "head-2")];
    for (task_id, head) in alone {
        run_required_checks(&fixture, task_id, "base", head, &[]).await;
    }
    let tasks = alone.map(|(task_id, head)| BatchTask {
        task_id,
        branch: format!("crewdeck/task/{task_id}"),
        head: head.to_owned(),
        left_out: None,
    });
    let batch = NewMergeBatch {
        finish_mode: FinishMode::Land,
        change: into_main(&fixture, "base", "combined"),
        tasks: tasks.to_vec(),
    };
    let batch = writer.open_merge_batch(batch, "the tasks changed").await;
    let batch = batch.unwrap().unwrap();
    run_required_checks(&fixture, first, "base", "combined", &["test"]).await;
    let title = "These 2 tasks do not pass together";
    writer
        .post_merge_batch_card(batch.id, title, "<p>private body</p>", decision())
        .await
        .unwrap()
        .unwrap();

    let waiting = short(&service.next().await.json());
    assert_eq!(waiting, json!(["card.waiting", title, null, null, null]));
    run_required_checks(&fixture, first, "base", "head-3", &["test"]).await;
    let failed = short(&service.next().await.json());
    assert_eq!(
        failed,
        json!(["check.failed", null, "npm test", null, null])
    );
    fixture.all_events_read().await;
    assert_eq!(fixture.runs().len(), 2);
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_or_a_token_in_a_required_check_never_leaves_this_computer() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CheckFailed],
            &service.address,
        )
        .await;
    let folder = format!("{}/tools", fixture.project.repo_path);
    let token = format!("ghp_{}", "a".repeat(36));
    require(&fixture, &["make", "-C", &folder]).await;
    require(&fixture, &["deploy", &token]).await;
    require(&fixture, &["npm", "test"]).await;
    let driver = fixture.driver();
    run_required_checks(
        &fixture,
        fixture.task.id,
        "base",
        "head",
        &[&folder, &token, "test"],
    )
    .await;
    assert_eq!(
        service.next().await.json()["data"]["check"],
        "make -C [removed], deploy [removed], npm test"
    );
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_failed_checks_with_the_same_name_are_named_once() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CheckFailed],
            &service.address,
        )
        .await;
    let driver = fixture.driver();
    let checks = ["lint: failed", "test: failed", "test: failed"];
    let failed = merge_card("head-1", Some(PullRequestNeed::FailedCheck), &checks);
    show_merge_card(&fixture, failed).await;
    assert_eq!(service.next().await.json()["data"]["check"], "lint, test");
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crewmate_that_gets_a_fresh_agent_session_did_not_start_again() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::TaskStarted],
            &service.address,
        )
        .await;
    let driver = fixture.driver();
    let session = fixture.start_session(SessionRole::Builder).await;
    service.next().await;
    let writer = fixture.store.writer();
    writer
        .replace_acp_session(session.id, "fresh", None)
        .await
        .unwrap();
    fixture.all_events_read().await;
    assert_eq!(fixture.runs().len(), 1);
    writer
        .set_session_state(session.id, SessionState::Closed, None)
        .await
        .unwrap();
    fixture.start_session(SessionRole::Builder).await;
    service.next().await;
    assert_eq!(fixture.runs().len(), 2);
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_cannot_be_saved_is_saved_a_second_later_and_sent_once() {
    for column in ["tries", "result"] {
        let (fixture, mut waits) = Fixture::with_waits().await;
        let mut service = Service::answering(&[]).await;
        fixture
            .webhook(
                HookKind::Webhook,
                &[HookEvent::TaskStarted],
                &service.address,
            )
            .await;
        fixture.change_database(&format!(
            "CREATE TRIGGER no_room BEFORE UPDATE OF {column} ON hook_runs
             BEGIN SELECT RAISE(ABORT, 'no space left'); END"
        ));
        let driver = fixture.driver();
        fixture.start_session(SessionRole::Builder).await;
        let again_at_ms = tokio::time::timeout(Duration::from_secs(20), waits.recv())
            .await
            .expect("a pause after the failed write")
            .unwrap();
        assert_eq!(again_at_ms, START_MS + 1_000);
        assert_eq!(fixture.runs()[0].succeeded, None);
        fixture.change_database("DROP TRIGGER no_room");
        fixture.clock.advance_to(again_at_ms);
        service.next().await;
        let run = fixture.run_that(|run| run.succeeded.is_some()).await;
        assert_eq!((run.succeeded, run.tries), (Some(true), 1));
        service.nothing_more();
        driver.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_task_says_how_it_ended() {
    for ending in [
        "landed",
        "discarded",
        "closed",
        "cancelled",
        "moved",
        "done",
        "failed",
    ] {
        let fixture = Fixture::new().await;
        let mut service = Service::answering(&[]).await;
        let finished = [HookEvent::TaskFinished];
        fixture
            .webhook(HookKind::Webhook, &finished, &service.address)
            .await;
        let driver = fixture.driver();
        fixture.start_session(SessionRole::Builder).await;
        let writer = fixture.store.writer();
        let task_id = fixture.task.id;
        let card = writer
            .emit_card(task_id, "Land?", "body", CardShape::Note)
            .await
            .unwrap();
        let merge = LocalMergeDetails {
            branch: "crewdeck/work".to_owned(),
            base: "main".to_owned(),
            head: "head".to_owned(),
        };
        let mut to = TaskState::Done;
        let mut reason = "finished";
        match ending {
            "landed" => {
                let landed = writer.record_local_merged(task_id, card.id, merge).await;
                landed.unwrap();
            }
            "discarded" => {
                writer
                    .record_local_discarded(task_id, card.id, merge, "refs/kept", "head")
                    .await
                    .unwrap();
            }
            "closed" => {
                writer
                    .record_pull_request_opened(task_id, URL, "head", 8, "crewdeck/work")
                    .await
                    .unwrap();
                reason = PULL_REQUEST_CLOSED_REASON;
            }
            "cancelled" => to = TaskState::Cancelled,
            "failed" => to = TaskState::Failed,
            _ => {}
        }
        if ending == "moved" {
            writer
                .record_moved_away(
                    task_id,
                    "me/free-qr".to_owned(),
                    "refs/kept".to_owned(),
                    None,
                    "Moved".to_owned(),
                    "body".to_owned(),
                )
                .await
                .unwrap();
        } else {
            settle(&fixture, to, reason).await;
        }
        let message = service.next().await.json();
        assert_eq!(message["data"]["result"], ending);
        let url = &message["data"]["url"];
        assert_eq!(
            *url,
            if ending == "closed" {
                json!(URL)
            } else {
                Value::Null
            }
        );
        driver.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_finished_by_a_gitlab_merge_request_says_how_it_ended() {
    let url = "https://gitlab.com/me/free-qr/-/merge_requests/8";
    for (reason, result) in [
        (HostWords::GITLAB.closed_reason, "closed"),
        (HostWords::GITLAB.merged_reason, "merged"),
    ] {
        let fixture = Fixture::new().await;
        let mut service = Service::answering(&[]).await;
        let finished = [HookEvent::TaskFinished];
        fixture
            .webhook(HookKind::Webhook, &finished, &service.address)
            .await;
        let driver = fixture.driver();
        fixture.start_session(SessionRole::Builder).await;
        fixture
            .store
            .writer()
            .record_pull_request_opened(fixture.task.id, url, "head", 8, "crewdeck/work")
            .await
            .unwrap();
        settle(&fixture, TaskState::Done, reason).await;
        let message = service.next().await.json();
        assert_eq!(message["data"]["result"], result);
        assert_eq!(message["data"]["url"], url);
        driver.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hook_says_nothing_about_a_reviewer_or_another_project() {
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    fixture
        .webhook(
            HookKind::Webhook,
            &[HookEvent::CrewmateStopped],
            &service.address,
        )
        .await;
    let writer = fixture.store.writer();
    let other = writer.create_project("other", "/other").await.unwrap();
    let elsewhere = writer
        .add_hook(NewHook {
            name: "elsewhere".to_owned(),
            project_id: Some(other.id),
            kind: HookKind::Script,
            events: HookEvent::ALL.to_vec(),
            command: Some(vec!["/no/such".to_owned()]),
            key: None,
        })
        .await
        .unwrap();
    let driver = fixture.driver();
    let reviewer = fixture.start_session(SessionRole::Reviewer).await;
    writer
        .set_session_state(reviewer.id, SessionState::Dead, None)
        .await
        .unwrap();
    let builder = fixture.start_session(SessionRole::Builder).await;
    writer
        .set_session_state(builder.id, SessionState::Dead, None)
        .await
        .unwrap();
    assert_eq!(service.next().await.json()["type"], "crewmate.stopped");
    fixture.run_that(|run| run.succeeded.is_some()).await;
    assert_eq!(fixture.runs().len(), 1);
    let reader = fixture.store.reader().unwrap();
    let behind = reader.hooks_behind().unwrap();
    assert!(behind.iter().all(|(hook, _)| hook.id != elsewhere.id));
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_always_fails_runs_once_for_each_event_and_is_paused() {
    let fixture = Fixture::new().await;
    let program = std::env::current_exe().unwrap();
    let hook = fixture
        .program(
            HookKind::Script,
            &[HookEvent::CardWaiting],
            &[program.to_str().unwrap(), "--no-such-option"],
        )
        .await;
    let driver = fixture.driver();
    let writer = fixture.store.writer();
    for _ in 0..HOOK_FAILURES_BEFORE_PAUSE {
        writer
            .emit_card(fixture.task.id, "Keep it?", "body", decision())
            .await
            .unwrap();
    }
    let mut changes = fixture.store.subscribe_changes();
    let paused = loop {
        let hook = fixture.store.reader().unwrap().hook(hook.id).unwrap();
        if let Some(reason) = hook.paused_reason {
            break reason;
        }
        changes.changed().await.unwrap();
    };
    assert_eq!(paused, "it failed 10 times in a row");
    let runs = fixture.runs();
    assert_eq!(runs.len(), HOOK_FAILURES_BEFORE_PAUSE);
    assert!(runs.iter().all(|run| run.tries == 1), "{runs:?}");
    let detail = runs[0].detail.as_deref().unwrap();
    assert!(detail.contains("exit code"), "{detail}");
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_that_always_fails_stops_after_ten_runs_in_a_fast_burst_too() {
    let fixture = Fixture::new().await;
    let program = std::env::current_exe().unwrap();
    let hook = fixture
        .program(
            HookKind::Script,
            &[HookEvent::CardWaiting],
            &[program.to_str().unwrap(), "--no-such-option"],
        )
        .await;
    for _ in 0..HOOK_RUNS_BEFORE_PAUSE + 5 {
        fixture
            .store
            .writer()
            .emit_card(fixture.task.id, "Keep it?", "body", decision())
            .await
            .unwrap();
    }
    let driver = fixture.driver();
    let mut changes = fixture.store.subscribe_changes();
    while fixture.runs().is_empty() || fixture.runs().iter().any(|run| run.succeeded.is_none()) {
        changes.changed().await.unwrap();
    }
    let runs = fixture.runs();
    assert_eq!(runs.len(), HOOK_RUNS_BEFORE_PAUSE);
    let started = runs.iter().filter(|run| run.tries > 0).count();
    assert_eq!(started, HOOK_FAILURES_BEFORE_PAUSE);
    let paused = fixture.store.reader().unwrap().hook(hook.id).unwrap();
    assert_eq!(
        paused.paused_reason.as_deref(),
        Some("it failed 10 times in a row")
    );
    driver.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_pull_requests_of_a_task_with_a_second_target_are_told() {
    const SECOND_URL: &str = "https://github.com/me/free-qr/pull/9";
    let fixture = Fixture::new().await;
    let mut service = Service::answering(&[]).await;
    let events = [HookEvent::PullRequestOpened, HookEvent::CardWaiting];
    fixture
        .webhook(HookKind::Webhook, &events, &service.address)
        .await;
    let driver = fixture.driver();
    let writer = fixture.store.writer();
    let second = writer.clone().on_second_target();
    for (writer, url) in [(&writer, URL), (&second, SECOND_URL), (&second, SECOND_URL)] {
        writer
            .record_pull_request_opened(fixture.task.id, url, "head-1", 8, "crewdeck/work")
            .await
            .unwrap();
    }
    let ready = merge_card("head-1", Some(PullRequestNeed::Merge), &[]);
    let into_second = PullRequestCardDetails {
        url: SECOND_URL.to_owned(),
        ..ready.clone()
    };
    show_merge_card_by(&second, &fixture, into_second).await;
    show_merge_card(&fixture, ready).await;

    let mut told = Vec::new();
    for _ in 0..4 {
        let message = service.next().await.json();
        told.push((message["type"].clone(), message["data"]["url"].clone()));
    }
    let expected = [
        ("pull_request.opened", URL),
        ("pull_request.opened", SECOND_URL),
        ("card.waiting", SECOND_URL),
        ("card.waiting", URL),
    ];
    assert_eq!(told, expected.map(|(kind, url)| (json!(kind), json!(url))));
    driver.shutdown().await;
}

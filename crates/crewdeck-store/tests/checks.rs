#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::time::Duration;

use crewdeck_store::{Error, LocalMergeCardDetails, PullRequestCardDetails, Store, WaitingCheck};
use crewdeck_types::{
    CHECK_AGAIN_OPTION, CardShape, CheckCommand, CheckResult, CheckStanding, CommitIntoTarget,
    DecisionOption, InboxMessageBody, InboxRecipient, Project, ProjectCheck, TaskEventKind, TaskId,
    TaskState,
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    store: Store,
    project: Project,
    task: TaskId,
}

fn command(text: &str) -> CheckCommand {
    text.parse().unwrap()
}

fn check_again_shape() -> CardShape {
    CardShape::Decision {
        options: vec![DecisionOption {
            id: CHECK_AGAIN_OPTION.to_owned(),
            label: "Check again".to_owned(),
            recommended: true,
        }],
        answer: None,
        expired_at_ms: None,
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
        let writer = store.writer();
        let project = writer.create_project("demo", "/repos/demo").await.unwrap();
        let task = writer.create_task(project.id, "one", "").await.unwrap().id;
        Self {
            dir,
            store,
            project,
            task,
        }
    }

    async fn add(&self, text: &str) -> ProjectCheck {
        self.store
            .writer()
            .add_project_check(self.project.id, command(text), 30)
            .await
            .unwrap()
    }

    fn change(&self, base_head: &str, head: &str) -> CommitIntoTarget {
        CommitIntoTarget {
            project_id: self.project.id,
            base: "main".to_owned(),
            base_head: base_head.to_owned(),
            head: head.to_owned(),
        }
    }

    async fn start(&self, task: TaskId, change: &CommitIntoTarget, again: bool) -> bool {
        self.store
            .writer()
            .start_checks(task, change.clone(), again)
            .await
            .unwrap()
            .1
    }

    fn standing(&self, change: &CommitIntoTarget) -> CheckStanding {
        let reader = self.store.reader().unwrap();
        reader.required_checks(change).unwrap().standing()
    }

    fn next(&self) -> Option<WaitingCheck> {
        self.store.reader().unwrap().next_waiting_check().unwrap()
    }

    async fn end_next(&self, result: CheckResult) {
        let next = self.next().unwrap();
        let writer = self.store.writer();
        assert!(writer.begin_check_run(next.id).await.unwrap());
        writer
            .end_check_run(next.id, result, "the output".to_owned())
            .await
            .unwrap();
    }

    fn round_events(&self, task: TaskId) -> Vec<String> {
        let events = self.store.reader().unwrap().events(task).unwrap();
        events
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::ChecksStarted { head, commands, .. } => {
                    Some(format!("started {head} {}", commands.join(", ")))
                }
                TaskEventKind::ChecksEnded { head, failed, .. } => {
                    Some(format!("ended {head} {}", failed.join(", ")))
                }
                TaskEventKind::ChecksStopped { head, .. } => Some(format!("stopped {head}")),
                _ => None,
            })
            .collect()
    }

    async fn acknowledge_all(&self) {
        let reader = self.store.reader().unwrap();
        for message in reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
        {
            let writer = self.store.writer();
            writer.acknowledge_inbox_message(message.id).await.unwrap();
        }
    }

    fn told(&self) -> Vec<(TaskId, String)> {
        let reader = self.store.reader().unwrap();
        reader
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .unwrap()
            .into_iter()
            .filter_map(|message| match message.body {
                InboxMessageBody::ChecksEnded { task_id, head } => Some((task_id, head)),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn a_project_keeps_up_to_five_commands_in_order() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let first = fixture.add("cargo test").await;
    assert_eq!((first.command.as_str(), first.minutes), ("cargo test", 30));
    assert!(matches!(
        writer
            .add_project_check(fixture.project.id, command("cargo  test"), 5)
            .await,
        Err(Error::AlreadyExists(_))
    ));
    for text in ["b", "c", "d", "e"] {
        fixture.add(text).await;
    }
    assert!(matches!(
        writer
            .add_project_check(fixture.project.id, command("f"), 5)
            .await,
        Err(Error::Invalid(_))
    ));
    writer.delete_project_check(first.id).await.unwrap();
    fixture.add("f").await;
    let checks = fixture.store.reader().unwrap().project_checks().unwrap();
    let commands = checks.iter().map(|check| check.command.as_str());
    assert_eq!(commands.collect::<Vec<_>>(), ["b", "c", "d", "e", "f"]);
}

#[tokio::test]
async fn the_time_limit_can_be_changed_within_a_day() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let check = fixture.add("cargo test").await;
    for minutes in [0, 24 * 60 + 1] {
        assert!(matches!(
            writer.set_check_minutes(check.id, minutes).await,
            Err(Error::Invalid(_))
        ));
    }
    let changed = writer.set_check_minutes(check.id, 90).await.unwrap();
    assert_eq!(changed.minutes, 90);
    fixture
        .start(fixture.task, &fixture.change("b", "h"), false)
        .await;
    assert_eq!(
        fixture.next().unwrap().time_limit,
        Duration::from_secs(90 * 60)
    );
}

#[tokio::test]
async fn checks_run_in_order_and_the_assistant_is_told_once_when_all_ended() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    fixture.add("two").await;
    let change = fixture.change("b", "h");
    assert_eq!(fixture.standing(&change), CheckStanding::Missing);
    assert!(fixture.start(fixture.task, &change, false).await);
    assert!(!fixture.start(fixture.task, &change, false).await);
    assert_eq!(fixture.next().unwrap().command, command("one"));
    fixture.end_next(CheckResult::Failed).await;
    assert_eq!(fixture.standing(&change), CheckStanding::Waiting);
    assert!(fixture.told().is_empty());
    assert_eq!(fixture.next().unwrap().command, command("two"));
    fixture.end_next(CheckResult::Passed).await;

    assert_eq!(fixture.standing(&change), CheckStanding::Failed);
    assert_eq!(fixture.next(), None);
    assert_eq!(fixture.told(), [(fixture.task, "h".to_owned())]);
    assert_eq!(
        fixture.round_events(fixture.task),
        ["started h one, two", "ended h one"]
    );
}

#[tokio::test]
async fn checking_again_runs_only_what_did_not_pass() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    fixture.add("two").await;
    let change = fixture.change("b", "h");
    fixture.start(fixture.task, &change, false).await;
    fixture.end_next(CheckResult::Passed).await;
    fixture.end_next(CheckResult::TimedOut).await;
    assert!(!fixture.start(fixture.task, &change, false).await);
    assert!(fixture.start(fixture.task, &change, true).await);
    assert_eq!(fixture.next().unwrap().command, command("two"));
    fixture.end_next(CheckResult::Passed).await;
    assert_eq!(fixture.next(), None);
    assert_eq!(fixture.standing(&change), CheckStanding::Passed);
}

#[tokio::test]
async fn a_result_counts_only_for_the_same_command_commit_and_target() {
    let fixture = Fixture::new().await;
    let check = fixture.add("one").await;
    fixture
        .start(fixture.task, &fixture.change("b", "h"), false)
        .await;
    fixture.end_next(CheckResult::Passed).await;
    let mut other_target = fixture.change("b", "h");
    other_target.base = "release".to_owned();
    for (change, standing) in [
        (fixture.change("b", "h"), CheckStanding::Passed),
        (fixture.change("b", "h2"), CheckStanding::Missing),
        (fixture.change("b2", "h"), CheckStanding::Missing),
        (other_target, CheckStanding::Missing),
    ] {
        assert_eq!(fixture.standing(&change), standing, "{change:?}");
    }
    let writer = fixture.store.writer();
    writer.delete_project_check(check.id).await.unwrap();
    fixture.add("one --all").await;
    assert_eq!(
        fixture.standing(&fixture.change("b", "h")),
        CheckStanding::Missing
    );
}

#[tokio::test]
async fn a_newer_commit_stops_the_checks_of_the_older_one() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    let old = fixture.change("b", "h1");
    fixture.start(fixture.task, &old, false).await;
    let running = fixture.next().unwrap();
    fixture
        .start(fixture.task, &fixture.change("b", "h2"), false)
        .await;
    let reader = fixture.store.reader().unwrap();
    assert!(!reader.is_waiting_check(running.id).unwrap());
    assert_eq!(fixture.next().unwrap().change.head, "h2");
    fixture
        .store
        .writer()
        .end_check_run(running.id, CheckResult::Passed, String::new())
        .await
        .unwrap();
    assert_eq!(fixture.standing(&old), CheckStanding::Missing);
    assert_eq!(
        fixture.round_events(fixture.task),
        ["started h1 one", "stopped h1", "started h2 one"]
    );
}

#[tokio::test]
async fn a_finished_task_leaves_no_check_waiting() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    fixture
        .start(fixture.task, &fixture.change("b", "h"), false)
        .await;
    fixture
        .store
        .writer()
        .transition_task(fixture.task, TaskState::Cancelled, None)
        .await
        .unwrap();
    assert_eq!(fixture.next(), None);
    assert_eq!(
        fixture.round_events(fixture.task),
        ["started h one", "stopped h"]
    );
}

#[tokio::test]
async fn a_check_that_ran_when_crewdeck_stopped_waits_again() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    let change = fixture.change("b", "h");
    fixture.start(fixture.task, &change, false).await;
    let running = fixture.next().unwrap();
    fixture
        .store
        .writer()
        .begin_check_run(running.id)
        .await
        .unwrap();
    fixture.store.close().await;
    let store = Store::open(fixture.dir.path().join("crewdeck.db")).unwrap();
    let next = store.reader().unwrap().next_waiting_check().unwrap();
    assert_eq!(next, Some(running));
}

#[tokio::test]
async fn deleting_a_command_frees_the_work_it_held_back() {
    let fixture = Fixture::new().await;
    let check = fixture.add("one").await;
    let change = fixture.change("b", "h");
    let writer = fixture.store.writer();
    fixture.start(fixture.task, &change, false).await;
    fixture.end_next(CheckResult::Failed).await;
    fixture.acknowledge_all().await;
    writer
        .emit_local_merge_card(
            fixture.task,
            "A check failed",
            "<p>body</p>",
            check_again_shape(),
            LocalMergeCardDetails::new("task".to_owned(), change.clone()),
        )
        .await
        .unwrap();
    assert!(fixture.told().is_empty());
    writer.delete_project_check(check.id).await.unwrap();
    assert_eq!(fixture.told(), [(fixture.task, "h".to_owned())]);
    assert_eq!(fixture.standing(&change), CheckStanding::Passed);
}

#[tokio::test]
async fn deleting_a_command_frees_a_newer_commit_of_an_open_pull_request() {
    for (result, told) in [
        (CheckResult::Failed, vec!["newer"]),
        (CheckResult::Passed, vec![]),
    ] {
        let fixture = Fixture::new().await;
        let check = fixture.add("one").await;
        let writer = fixture.store.writer();
        let newer = fixture.change("b", "newer");
        fixture.start(fixture.task, &newer, false).await;
        fixture.end_next(result).await;
        fixture.acknowledge_all().await;
        writer
            .emit_pull_request_merge_card(
                fixture.task,
                "Not ready to merge",
                "<p>body</p>",
                check_again_shape(),
                PullRequestCardDetails {
                    url: "https://github.com/acme/demo/pull/1".to_owned(),
                    head: "pushed".to_owned(),
                    base: "main".to_owned(),
                    base_head: None,
                    checks: Vec::new(),
                    task_head: "newer".to_owned(),
                    ended: None,
                    need: None,
                },
                None,
            )
            .await
            .unwrap();
        writer.delete_project_check(check.id).await.unwrap();
        let heads = fixture.told().into_iter().map(|(_, head)| head);
        assert_eq!(heads.collect::<Vec<_>>(), told, "{result:?}");
    }
}

#[tokio::test]
async fn deleting_the_last_waiting_command_ends_the_round() {
    let fixture = Fixture::new().await;
    let check = fixture.add("one").await;
    fixture
        .start(fixture.task, &fixture.change("b", "h"), false)
        .await;
    fixture
        .store
        .writer()
        .delete_project_check(check.id)
        .await
        .unwrap();
    assert_eq!(fixture.next(), None);
    assert_eq!(
        fixture.round_events(fixture.task),
        ["started h one", "ended h "]
    );
    assert_eq!(fixture.told(), [(fixture.task, "h".to_owned())]);
}

#[tokio::test]
async fn a_removed_project_forgets_its_checks() {
    let fixture = Fixture::new().await;
    fixture.add("one").await;
    fixture
        .start(fixture.task, &fixture.change("b", "h"), false)
        .await;
    let writer = fixture.store.writer();
    writer
        .transition_task(fixture.task, TaskState::Cancelled, None)
        .await
        .unwrap();
    writer.remove_project(fixture.project.id).await.unwrap();
    let reader = fixture.store.reader().unwrap();
    assert!(reader.project_checks().unwrap().is_empty());
    assert_eq!(
        fixture.standing(&fixture.change("b", "h")),
        CheckStanding::Passed
    );
}

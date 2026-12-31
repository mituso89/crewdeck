#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{Error, OpenedPullRequest, Store};
use crewdeck_types::{
    CardPurpose, CardShape, CheckStanding, CommitIntoTarget, DecisionOption, SecondTarget,
    TaskEventKind, TaskId, TaskPullRequestState, TaskState,
};
use tempfile::TempDir;

const SECOND: &str = "test/integration";

struct Fixture {
    _dir: TempDir,
    store: Store,
    setting: SecondTarget,
    task: TaskId,
}

fn tester_shape() -> CardShape {
    CardShape::Decision {
        options: ["tester-confirmed", "tester-problem"]
            .map(|id| DecisionOption {
                id: id.to_owned(),
                label: id.to_owned(),
                recommended: false,
            })
            .to_vec(),
        answer: None,
        expired_at_ms: None,
    }
}

fn opened(target: &str, url: &str) -> OpenedPullRequest {
    OpenedPullRequest {
        target: target.to_owned(),
        branch: "crewdeck/work".to_owned(),
        head: "own".to_owned(),
        task_head: "task".to_owned(),
        draft: target == "main",
        url: url.to_owned(),
        number: 1,
    }
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("crewdeck.db")).unwrap();
        let writer = store.writer();
        let project = writer.create_project("demo", "/repos/demo").await.unwrap();
        let task = writer.create_task(project.id, "one", "").await.unwrap().id;
        let setting = SecondTarget {
            project_id: project.id,
            branch: SECOND.to_owned(),
            first_draft: true,
            first_label: Some("bug".to_owned()),
            first_assignee: None,
        };
        Self {
            _dir: dir,
            store,
            setting,
            task,
        }
    }

    fn saved(&self) -> Vec<SecondTarget> {
        self.store.reader().unwrap().second_targets().unwrap()
    }

    fn rows(&self) -> Vec<(String, TaskPullRequestState, bool)> {
        let requests = self.store.reader().unwrap().task_pull_requests(self.task);
        requests
            .unwrap()
            .into_iter()
            .map(|request| (request.url.unwrap(), request.state, request.draft))
            .collect()
    }

    async fn tester_card(&self, url: &str) -> crewdeck_store::Result<crewdeck_types::Card> {
        self.store
            .writer()
            .emit_tester_card(
                self.task,
                url.to_owned(),
                "With the tester".to_owned(),
                "body".to_owned(),
                tester_shape(),
            )
            .await
    }
}

#[tokio::test]
async fn a_project_has_one_second_target_until_it_is_turned_off_or_removed() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let project = fixture.setting.project_id;
    let typed = SecondTarget {
        branch: format!(" {SECOND} "),
        first_label: Some(" bug ".to_owned()),
        first_assignee: Some("  ".to_owned()),
        ..fixture.setting.clone()
    };
    assert_eq!(
        writer.set_second_target(typed).await.unwrap(),
        fixture.setting
    );
    let changed = SecondTarget {
        branch: "staging".to_owned(),
        first_draft: false,
        ..fixture.setting.clone()
    };
    writer.set_second_target(changed.clone()).await.unwrap();
    assert_eq!(fixture.saved(), [changed]);

    let empty = SecondTarget {
        branch: " ".to_owned(),
        ..fixture.setting.clone()
    };
    let refused = writer.set_second_target(empty).await.unwrap_err();
    assert!(matches!(refused, Error::Invalid(_)), "{refused}");

    writer.remove_second_target(project).await.unwrap();
    assert_eq!(fixture.saved(), []);
    writer
        .set_second_target(fixture.setting.clone())
        .await
        .unwrap();
    writer
        .settle_task(
            fixture.task,
            TaskState::Cancelled,
            "not needed".to_owned(),
            "Cancelled".to_owned(),
            "body".to_owned(),
        )
        .await
        .unwrap();
    writer.remove_project(project).await.unwrap();
    let reader = fixture.store.reader().unwrap();
    assert_eq!(reader.second_target(project).unwrap(), None);
}

#[tokio::test]
async fn a_new_pull_request_replaces_the_open_one_into_the_same_target_only() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let second = writer.clone().on_second_target();
    let open = async |writer: &crewdeck_store::Writer, target, url| {
        writer
            .record_task_pull_request_opened(fixture.task, opened(target, url))
            .await
            .unwrap()
            .kind
    };
    let first = open(&writer, "main", "u1").await;
    assert!(matches!(first, TaskEventKind::PullRequestOpened { .. }));
    let wrapped = open(&second, SECOND, "u2").await;
    assert!(matches!(wrapped, TaskEventKind::OnSecondTarget { .. }));
    open(&second, SECOND, "u3").await;
    open(&second, SECOND, "u3").await;

    use TaskPullRequestState::{Closed, Merged, Open};
    assert_eq!(
        fixture.rows(),
        [
            ("u1".to_owned(), Open, true),
            ("u2".to_owned(), Closed, false),
            ("u3".to_owned(), Open, false)
        ]
    );
    second
        .record_pull_request_merged(fixture.task, "u3", "own")
        .await
        .unwrap();
    writer
        .record_pull_request_ready(fixture.task, "u1".to_owned())
        .await
        .unwrap();
    assert_eq!(fixture.rows()[0], ("u1".to_owned(), Open, false));
    assert_eq!(fixture.rows()[2].1, Merged);
}

#[tokio::test]
async fn one_tester_card_is_shown_for_merged_work() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let second = writer.clone().on_second_target();
    second
        .record_task_pull_request_opened(fixture.task, opened(SECOND, "u2"))
        .await
        .unwrap();
    assert!(fixture.tester_card("u2").await.is_err());
    second
        .record_pull_request_merged(fixture.task, "u2", "own")
        .await
        .unwrap();

    let card = fixture.tester_card("u2").await.unwrap();
    assert_eq!(card.purpose, CardPurpose::Decision);
    assert_eq!(fixture.tester_card("u2").await.unwrap().id, card.id);
    writer
        .expire_decision(card.id, "newer work".to_owned())
        .await
        .unwrap();
    let again = fixture.tester_card("u2").await.unwrap();
    assert_ne!(again.id, card.id);
    writer
        .answer_decision(again.id, "tester-problem", None)
        .await
        .unwrap();
    let newest = fixture.tester_card("u2").await.unwrap();
    assert_ne!(newest.id, again.id);
    let reader = fixture.store.reader().unwrap();
    let requests = reader.task_pull_requests(fixture.task).unwrap();
    assert_eq!(requests[0].tester_card_id, Some(newest.id));
    writer
        .answer_decision(newest.id, "tester-confirmed", None)
        .await
        .unwrap();
    assert_eq!(fixture.tester_card("u2").await.unwrap().id, newest.id);
}

#[tokio::test]
async fn checks_for_one_target_do_not_stop_the_checks_for_the_other() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let project_id = fixture.setting.project_id;
    writer
        .set_second_target(fixture.setting.clone())
        .await
        .unwrap();
    writer
        .add_project_check(project_id, "npm test".parse().unwrap(), 30)
        .await
        .unwrap();
    let change = |base: &str, head: &str| CommitIntoTarget {
        project_id,
        base: base.to_owned(),
        base_head: "base".to_owned(),
        head: head.to_owned(),
    };
    let changes = [
        change("main", "one"),
        change(SECOND, "one"),
        change("main", "two"),
        change(SECOND, "two"),
    ];
    for change in &changes {
        writer
            .start_checks(fixture.task, change.clone(), false)
            .await
            .unwrap();
    }
    let reader = fixture.store.reader().unwrap();
    let standings = changes.map(|change| reader.required_checks(&change).unwrap().standing());
    assert_eq!(
        standings,
        [
            CheckStanding::Missing,
            CheckStanding::Missing,
            CheckStanding::Waiting,
            CheckStanding::Waiting
        ]
    );
}

#[tokio::test]
async fn checks_of_two_open_pull_requests_stay_apart_after_the_setting_changed() {
    for branch in [None, Some("staging"), Some("main")] {
        let fixture = Fixture::new().await;
        let writer = fixture.store.writer();
        let project_id = fixture.setting.project_id;
        writer
            .set_second_target(fixture.setting.clone())
            .await
            .unwrap();
        writer
            .add_project_check(project_id, "npm test".parse().unwrap(), 30)
            .await
            .unwrap();
        writer
            .record_task_pull_request_opened(fixture.task, opened("main", "u1"))
            .await
            .unwrap();
        writer
            .clone()
            .on_second_target()
            .record_task_pull_request_opened(fixture.task, opened(SECOND, "u2"))
            .await
            .unwrap();
        match branch {
            None => writer.remove_second_target(project_id).await.unwrap(),
            Some(branch) => {
                let changed = SecondTarget {
                    branch: branch.to_owned(),
                    ..fixture.setting.clone()
                };
                writer.set_second_target(changed).await.unwrap();
            }
        }
        let change = |base: &str, base_head: &str| CommitIntoTarget {
            project_id,
            base: base.to_owned(),
            base_head: base_head.to_owned(),
            head: "own".to_owned(),
        };
        let changes = [
            change("main", "old"),
            change(SECOND, "old"),
            change("main", "new"),
            change(SECOND, "new"),
        ];
        for change in &changes {
            writer
                .start_checks(fixture.task, change.clone(), false)
                .await
                .unwrap();
        }
        let reader = fixture.store.reader().unwrap();
        let standings = changes.map(|change| reader.required_checks(&change).unwrap().standing());
        assert_eq!(
            standings,
            [
                CheckStanding::Missing,
                CheckStanding::Missing,
                CheckStanding::Waiting,
                CheckStanding::Waiting
            ],
            "{branch:?}"
        );
    }
}

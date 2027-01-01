#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_store::{
    LocalMergeCardDetails, OpenedPullRequest, PullRequestCardDetails, Store, Writer,
};
use crewdeck_types::{Card, CardId, CardShape, DecisionOption, PullRequestNeed, TaskId};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    store: Store,
    task: TaskId,
}

fn question() -> CardShape {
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

fn pull_request(need: Option<PullRequestNeed>, head: &str) -> PullRequestCardDetails {
    PullRequestCardDetails {
        url: "https://example.test/pr/1".to_owned(),
        head: head.to_owned(),
        base: "main".to_owned(),
        base_head: None,
        checks: Vec::new(),
        task_head: head.to_owned(),
        ended: None,
        need,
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
            _dir: dir,
            store,
            task,
        }
    }

    async fn post(&self, writer: &Writer, need: Option<PullRequestNeed>, head: &str) -> Card {
        let details = pull_request(need, head);
        writer
            .emit_pull_request_merge_card(self.task, "Merge?", "body", question(), details, None)
            .await
            .unwrap()
    }

    async fn post_again(
        &self,
        writer: &Writer,
        old: &Card,
        need: Option<PullRequestNeed>,
        head: &str,
    ) -> Card {
        let details = pull_request(need, head);
        writer
            .replace_open_pull_request_merge_card(
                old.id,
                "Merge?",
                "body",
                question(),
                details,
                "refreshed",
            )
            .await
            .unwrap()
            .unwrap()
    }

    fn mark(&self, card: &Card) -> Option<CardId> {
        let snapshot = self.store.reader().unwrap().snapshot().unwrap();
        assert!(snapshot.open_cards.iter().any(|open| open.id == card.id));
        snapshot
            .notice_marks
            .iter()
            .find(|marked| marked.card_id == card.id)
            .map(|marked| marked.mark)
    }
}

#[tokio::test]
async fn a_question_and_a_local_merge_have_their_own_mark_and_a_note_has_none() {
    let fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let plain = writer
        .emit_card(fixture.task, "Which one?", "body", question())
        .await
        .unwrap();
    let note = writer
        .emit_card(fixture.task, "Landed", "body", CardShape::Note)
        .await
        .unwrap();
    let local = writer
        .emit_local_merge_card(
            fixture.task,
            "Land?",
            "body",
            question(),
            LocalMergeCardDetails {
                branch: "task".to_owned(),
                base: "main".to_owned(),
                base_head: "base".to_owned(),
                head: "head".to_owned(),
            },
        )
        .await
        .unwrap();
    writer.take_unnoticed_cards().await.unwrap();
    assert_eq!(fixture.mark(&plain), Some(plain.id));
    assert_eq!(fixture.mark(&note), None);
    assert_eq!(fixture.mark(&local), Some(local.id));
}

#[tokio::test]
async fn a_pull_request_keeps_its_mark_until_the_need_or_the_head_changes() {
    use PullRequestNeed::{FailedCheck, Merge};
    let fixture = Fixture::new().await;
    let first_target = fixture.store.writer();
    let second_target = first_target.clone().on_second_target();
    second_target
        .record_task_pull_request_opened(
            fixture.task,
            OpenedPullRequest {
                target: "test".to_owned(),
                branch: "crewdeck/work".to_owned(),
                head: "a".to_owned(),
                task_head: "a".to_owned(),
                draft: false,
                url: "https://example.test/pr/1".to_owned(),
                number: 1,
            },
        )
        .await
        .unwrap();
    let mut elsewhere = None;
    for (writer, other) in [
        (&first_target, &second_target),
        (&second_target, &first_target),
    ] {
        let waiting = fixture.post(writer, None, "a").await;
        assert_eq!(fixture.mark(&waiting), None);
        let offered = fixture.post_again(writer, &waiting, Some(Merge), "a").await;
        assert_eq!(fixture.mark(&offered), Some(offered.id));
        if elsewhere.is_none() {
            elsewhere = Some(fixture.post(other, Some(FailedCheck), "a").await);
        }
        let same = fixture.post_again(writer, &offered, Some(Merge), "a").await;
        assert_eq!(fixture.mark(&same), Some(offered.id));
        let quiet = fixture.post_again(writer, &same, None, "a").await;
        assert_eq!(fixture.mark(&quiet), None);
        let back = fixture.post_again(writer, &quiet, Some(Merge), "a").await;
        assert_eq!(fixture.mark(&back), Some(offered.id));
        let moved = fixture.post_again(writer, &back, Some(Merge), "b").await;
        assert_eq!(fixture.mark(&moved), Some(moved.id));
        let failed = fixture
            .post_again(writer, &moved, Some(FailedCheck), "b")
            .await;
        assert_eq!(fixture.mark(&failed), Some(failed.id));
    }
}

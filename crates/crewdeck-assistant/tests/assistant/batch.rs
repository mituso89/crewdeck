use std::path::PathBuf;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::Git;
use crewdeck_store::{BatchState, NewAgentSession};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardId, CardPurpose, CardShape, CareLevel, FinishMode,
    LocalMergeAction, ReviewRequest, ReviewVerdict, SessionRole, SessionState, Task, TaskEventKind,
    TaskId, TaskState, WorkerLocation,
};
use serde_json::{Value, json};

use crate::finish::{answer, answer_with_note, cards, events, kept_ref, ref_exists, run_git, task};
use crate::review::{install_crew_script, reviewer_turn};
use crate::support::{
    Fixture, git_output, immediate_turn, mcp_results, received_prompts,
    run_with_three_quarters_of_the_stack,
};

const BUILDER: &str = "swe-2-1-medium";
const LATE_DISCARD_PROMPT: &str = "crewdeck did not carry that answer out";

pub(crate) struct Finished {
    pub(crate) id: TaskId,
    pub(crate) key: String,
    pub(crate) head: String,
    pub(crate) worktree: PathBuf,
}

pub(crate) struct Shelf {
    pub(crate) fixture: Fixture,
    pub(crate) repo: PathBuf,
}

impl Shelf {
    pub(crate) async fn new(care: CareLevel) -> Self {
        let fixture = Fixture::new(&json!([]), &json!([immediate_turn()])).await;
        fixture
            .store
            .writer()
            .set_project_care(fixture.project.id, care)
            .await
            .expect("care");
        let repo = fixture.dir.path().join("repo");
        Self { fixture, repo }
    }

    pub(crate) fn git(&self) -> Git {
        Git::new(&self.repo, self.fixture.dir.path().join("worktrees"))
    }

    pub(crate) fn main(&self) -> String {
        git_output(&self.repo, &["rev-parse", "refs/heads/main"])
    }

    pub(crate) async fn finished(&self, title: &str, file: &str, content: &str) -> Finished {
        self.finished_with(title, file, content, BUILDER).await
    }

    pub(crate) async fn finished_with(
        &self,
        title: &str,
        file: &str,
        content: &str,
        model: &str,
    ) -> Finished {
        let project = &self.fixture.project;
        let writer = self.fixture.store.writer();
        let task = writer
            .create_task(project.id, title, format!("brief of {title}"))
            .await
            .expect("task");
        let worktree = self
            .git()
            .create_worktree(task.id, "main")
            .await
            .expect("worktree");
        let head = commit(&worktree.path, file, content, title);
        self.closed_session(task.id, SessionRole::Builder, model, None)
            .await;
        let done = Finished {
            id: task.id,
            key: project.task_key(task.number),
            head,
            worktree: worktree.path,
        };
        self.review(&done, model).await;
        done
    }

    pub(crate) async fn review(&self, done: &Finished, builder: &str) {
        let head = git_output(&done.worktree, &["rev-parse", "HEAD"]);
        let request = ReviewRequest {
            head,
            base: self.main(),
            builder_model: Some(builder.to_owned()),
            reviewer_model: "single-reviewer".to_owned(),
            asked_model: None,
        };
        self.closed_session(
            done.id,
            SessionRole::Reviewer,
            "single-reviewer",
            Some(request),
        )
        .await;
        for message in self.fixture.assistant_messages() {
            self.fixture
                .store
                .writer()
                .acknowledge_inbox_message(message.id)
                .await
                .expect("acknowledge");
        }
    }

    pub(crate) async fn closed_session(
        &self,
        task_id: TaskId,
        role: SessionRole,
        model: &str,
        request: Option<ReviewRequest>,
    ) {
        let writer = self.fixture.store.writer();
        let new = NewAgentSession {
            id: AgentSessionId::new(),
            task_id,
            agent: AgentKind::Devin,
            model: Some(model.to_owned()),
            mode: None,
            acp_session_id: AgentSessionId::new().to_string(),
            worktree_path: None,
            role,
            worker_location: WorkerLocation::Local,
        };
        let id = new.id;
        match request {
            Some(request) => {
                writer
                    .record_review_session(new, request)
                    .await
                    .expect("review session");
                writer
                    .record_review(
                        id,
                        ReviewVerdict::LooksGood,
                        "fine alone".to_owned(),
                        Vec::new(),
                    )
                    .await
                    .expect("review");
            }
            None => {
                writer.record_session(new, "build").await.expect("session");
            }
        }
        writer
            .set_session_state(id, SessionState::Closed, None)
            .await
            .expect("close session");
    }

    pub(crate) fn signal(&self, name: &str) -> PathBuf {
        self.fixture.dir.path().join(name)
    }

    pub(crate) fn give_signal(&self, name: &str) {
        std::fs::write(self.signal(name), "").expect("signal");
    }

    pub(crate) fn script(&self, turns: &[Value]) {
        let mut turns = turns.to_vec();
        turns.extend((0..12).map(|_| immediate_turn()));
        self.fixture
            .replace_assistant_script(&crate::support::base_script(
                "assistant-session",
                &json!(turns),
            ));
    }

    pub(crate) fn batch_cards(&self) -> Vec<Card> {
        let mut found = self
            .fixture
            .tasks()
            .iter()
            .flat_map(|task| cards(&self.fixture, task.id))
            .filter(|card| !card.together.is_empty())
            .collect::<Vec<_>>();
        found.sort_by_key(|card| card.id);
        found
    }

    pub(crate) fn open_batch_card(&self) -> Option<Card> {
        self.batch_cards().into_iter().find(is_open)
    }

    pub(crate) async fn wait_for_batch_card(&self) -> Card {
        self.fixture
            .wait_through_steps(
                || self.open_batch_card().is_some(),
                "the card that lands tasks together",
            )
            .await;
        self.open_batch_card().expect("open batch card")
    }

    pub(crate) fn single_card(&self, id: TaskId) -> Card {
        cards(&self.fixture, id)
            .into_iter()
            .rfind(|card| card.purpose == CardPurpose::Merge && card.together.is_empty())
            .expect("single merge card")
    }

    pub(crate) async fn wait_for_done(&self, tasks: &[&Finished]) {
        self.fixture
            .wait_through_steps(
                || {
                    tasks
                        .iter()
                        .all(|done| task(&self.fixture, done.id).state == TaskState::Done)
                },
                "the tasks to finish",
            )
            .await;
    }

    pub(crate) async fn wait_for_note(&self, id: TaskId, title: &str) -> Card {
        let found = || {
            cards(&self.fixture, id)
                .into_iter()
                .find(|card| card.title.starts_with(title))
        };
        self.fixture
            .wait_through_steps(|| found().is_some(), title)
            .await;
        found().expect("note card")
    }
}

pub(crate) fn is_open(card: &Card) -> bool {
    matches!(
        card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: None,
            ..
        }
    )
}

pub(crate) fn commit(dir: &std::path::Path, file: &str, content: &str, message: &str) -> String {
    std::fs::write(dir.join(file), content).expect("write");
    run_git(dir, &["add", "--", file]);
    run_git(dir, &["commit", "-q", "-m", message]);
    git_output(dir, &["rev-parse", "HEAD"])
}

pub(crate) fn settle(outcome: &str, tasks: &[&Finished]) -> Value {
    let steps = tasks
        .iter()
        .map(|done| {
            json!({"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":done.id,"outcome":outcome,"reason":"the work is finished"
            }})
        })
        .collect::<Vec<_>>();
    json!({"steps":steps,"response":{"stopReason":"end_turn","usage":null}})
}

pub(crate) fn after_signal(shelf: &Shelf, name: &str, mut turn: Value) -> Value {
    let steps = turn["steps"].as_array_mut().expect("steps");
    steps.insert(0, json!({"type":"waitForFile","path":shelf.signal(name)}));
    turn
}

fn steps_turn(steps: &Value) -> Value {
    json!({"steps":steps,"response":{"stopReason":"end_turn","usage":null}})
}

fn was_discarded(fixture: &Fixture, id: TaskId) -> bool {
    events(fixture, id)
        .iter()
        .any(|event| matches!(event.kind, TaskEventKind::LocalDiscarded { .. }))
}

fn refused_actions(fixture: &Fixture, card_id: CardId, id: TaskId) -> Vec<LocalMergeAction> {
    events(fixture, id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused {
                card_id: refused,
                action,
                ..
            } if refused == card_id => Some(action),
            _ => None,
        })
        .collect()
}

pub(crate) async fn wait_for_prompt(fixture: &Fixture, text: &'static str) -> String {
    let lines = fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains(text))
        })
        .await;
    received_prompts(&lines)
        .into_iter()
        .rfind(|prompt| prompt.contains(text))
        .expect("prompt")
}

pub(crate) fn settle_results(fixture: &Fixture) -> Vec<Value> {
    mcp_results(
        &crate::support::read_log_lines(&fixture.assistant_log),
        "settle_task",
    )
    .into_iter()
    .map(|line| line["result"]["structuredContent"].clone())
    .collect()
}

fn merged_with(fixture: &Fixture, id: TaskId) -> Vec<(CardId, String)> {
    events(fixture, id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::LocalMerged { card_id, head, .. } => Some((card_id, head)),
            _ => None,
        })
        .collect()
}

pub(crate) fn batch_state(fixture: &Fixture, card: &Card) -> BatchState {
    fixture
        .read(|reader| reader.merge_batch_on_card(card.id))
        .expect("batch")
        .state
}

pub(crate) fn batch_refs(shelf: &Shelf) -> String {
    git_output(
        &shelf.repo,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/crewdeck/batches/",
        ],
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_card_lands_the_finished_tasks_together_and_leaves_out_a_conflict() {
    let shelf = Shelf::new(CareLevel::Quick).await;
    let one = shelf.finished("Add one", "shared.txt", "one\n").await;
    let clash = shelf.finished("Add <clash>", "shared.txt", "clash\n").await;
    let mut two = shelf.finished("Add two", "two.txt", "two\n").await;
    let first_of_two = two.head.clone();
    two.head = commit(&two.worktree, "three.txt", "three\n", "And three");
    shelf.script(&[settle("done", &[&one, &clash, &two])]);
    let base = shelf.main();
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    shelf
        .fixture
        .wait_through_steps(
            || settle_results(&shelf.fixture).len() == 3,
            "three settles",
        )
        .await;
    let card = shelf.wait_for_batch_card().await;

    assert_eq!(card.title, "Land these 2 tasks together?");
    assert_eq!(card.purpose, CardPurpose::Merge);
    assert_eq!(card.together, [one.id, two.id]);
    let CardShape::Decision { options, .. } = &card.shape else {
        panic!("a decision card");
    };
    assert_eq!(options.len(), 1);
    assert_eq!(
        (
            options[0].id.as_str(),
            options[0].label.as_str(),
            options[0].recommended
        ),
        ("land", "Land 2 tasks", true)
    );
    for text in [
        one.key.as_str(),
        two.key.as_str(),
        &one.head[..12],
        &first_of_two[..12],
        &two.head[..12],
        "And three",
        &base[..12],
        "Add &lt;clash&gt;: its changes conflict with the tasks above in shared.txt",
    ] {
        assert!(card.body_html.contains(text), "{text}: {}", card.body_html);
    }
    assert!(!card.body_html.contains(&clash.head[..12]));
    assert_eq!(shelf.main(), base);
    let results = settle_results(&shelf.fixture);
    assert_eq!(results[0]["landTogether"], Value::Null);
    assert!(
        results[2]["landTogether"]
            .as_str()
            .expect("news")
            .starts_with(&format!(
                "One card offers to land {} and {} together.",
                one.key, two.key
            ))
    );
    for done in [&one, &clash, &two] {
        assert!(is_open(&shelf.single_card(done.id)));
    }

    answer(&shelf.fixture, &card, "land").await;
    shelf.wait_for_done(&[&one, &two]).await;
    shelf.fixture.wait_for_assistant_empty().await;

    let merges = git_output(
        &shelf.repo,
        &[
            "log",
            "--first-parent",
            "--format=%s %P",
            &format!("{base}..main"),
        ],
    );
    let merges = merges.lines().collect::<Vec<_>>();
    assert_eq!(merges.len(), 2, "{merges:?}");
    assert!(merges[0].starts_with(&format!("Merge {}: Add two ", two.key)));
    assert!(merges[0].ends_with(&two.head));
    assert!(merges[1].ends_with(&format!("{base} {}", one.head)));
    assert_eq!(git_output(&shelf.repo, &["status", "--porcelain"]), "");
    for done in [&one, &two] {
        assert_eq!(
            merged_with(&shelf.fixture, done.id),
            [(card.id, done.head.clone())]
        );
        assert!(!is_open(&shelf.single_card(done.id)));
        assert!(!done.worktree.exists());
        assert!(ref_exists(&shelf.repo, &kept_ref(done.id)));
        let receipt = shelf.wait_for_note(done.id, "Merged: ").await;
        let other = if done.id == one.id {
            &two.key
        } else {
            &one.key
        };
        assert!(
            receipt
                .body_html
                .contains(&format!("landed together with {other}")),
            "{}",
            receipt.body_html
        );
    }
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    assert_eq!(batch_refs(&shelf), "");
    assert_eq!(task(&shelf.fixture, clash.id).state, TaskState::Waiting);
    let left = shelf.single_card(clash.id);
    assert!(
        matches!(&left.shape, CardShape::Decision { options, .. } if options.iter().all(|option| option.id == "discard"))
    );
    assert!(shelf.open_batch_card().is_none());
    shelf.fixture.stop(assistant, crew).await;
}

#[test]
fn default_care_reviews_the_combined_work_with_a_model_no_builder_used() {
    run_with_three_quarters_of_the_stack(async {
        let shelf = Shelf::new(CareLevel::Default).await;
        let one = shelf.finished("Add one", "one.txt", "one\n").await;
        let two = shelf
            .finished_with("Add two", "two.txt", "two\n", "opus")
            .await;
        install_crew_script(
            &shelf.fixture,
            &json!([immediate_turn()]),
            "sonnet",
            &json!([reviewer_turn("looksGood", "they fit", &json!([]))]),
            &[BUILDER, "opus", "sonnet"],
        );
        shelf.script(&[settle("done", &[&one, &two])]);
        let (assistant, crew) = shelf.fixture.start_with_nested_crew_state().await;
        shelf.fixture.post_user("settle them").await;
        shelf
            .fixture
            .wait_through_steps(|| settle_results(&shelf.fixture).len() == 2, "two settles")
            .await;
        assert!(shelf.batch_cards().is_empty());
        assert!(
            settle_results(&shelf.fixture)[1]["landTogether"]
                .as_str()
                .expect("news")
                .starts_with("An independent review now looks at ")
        );

        let card = shelf.wait_for_batch_card().await;
        let request = events(&shelf.fixture, one.id)
            .into_iter()
            .rev()
            .find_map(|event| match event.kind {
                TaskEventKind::ReviewRequested { request, .. } => Some(request),
                _ => None,
            })
            .expect("combined review request");
        assert_eq!(request.reviewer_model, "sonnet");
        assert_eq!(request.base, shelf.main());
        assert!(
            card.body_html.starts_with(&format!(
                "<p>Review: looks good · sonnet on Devin · head {}</p>",
                &request.head[..12]
            )),
            "{}",
            card.body_html
        );
        let brief = received_prompts(&crate::support::read_log_lines(&shelf.fixture.crew_log))
            .into_iter()
            .find(|prompt| prompt.contains("2 finished tasks of one project"))
            .expect("combined review brief");
        for text in ["brief of Add one", "brief of Add two", "one.txt", "two.txt"] {
            assert!(brief.contains(text), "{text}");
        }
        let lines = shelf
            .fixture
            .wait_for_assistant_log(|lines| {
                received_prompts(lines).iter().any(|prompt| {
                    prompt.contains("joined into one commit, not at the task named above")
                })
            })
            .await;
        let told = received_prompts(&lines).pop().expect("review message");
        assert!(told.contains("You need to do nothing more for this review."));
        assert!(!told.contains("call settle_task with outcome done again to offer the work"));

        answer(&shelf.fixture, &card, "land").await;
        shelf.wait_for_done(&[&one, &two]).await;
        assert_eq!(shelf.main(), request.head);
        shelf.fixture.wait_for_assistant_empty().await;
        shelf.fixture.stop(assistant, crew).await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_combined_review_that_needs_changes_shows_it_and_does_not_recommend_land() {
    let shelf = Shelf::new(CareLevel::Default).await;
    let one = shelf.finished("Add one", "one.txt", "one\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    install_crew_script(
        &shelf.fixture,
        &json!([immediate_turn()]),
        "opus",
        &json!([reviewer_turn(
            "needsChanges",
            "they clash",
            &json!([{"file":"two.txt","line":1,"note":"uses what one removed"}])
        )]),
        &[BUILDER, "opus"],
    );
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start_with_nested_crew_state().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    assert!(card.body_html.contains("needs changes (1 finding)"));
    assert!(matches!(&card.shape, CardShape::Decision { options, .. } if !options[0].recommended));
    let lines = shelf
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("find the task it belongs to"))
        })
        .await;
    drop(lines);
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_model_that_no_builder_used_the_tasks_keep_only_their_own_cards() {
    let shelf = Shelf::new(CareLevel::Default).await;
    let one = shelf.finished("Add one", "one.txt", "one\n").await;
    let two = shelf
        .finished_with("Add two", "two.txt", "two\n", "opus")
        .await;
    install_crew_script(
        &shelf.fixture,
        &json!([immediate_turn()]),
        "opus",
        &json!([reviewer_turn("looksGood", "never asked", &json!([]))]),
        &[BUILDER, "opus"],
    );
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start_with_nested_crew_state().await;
    shelf.fixture.post_user("settle them").await;
    shelf
        .fixture
        .wait_through_steps(|| settle_results(&shelf.fixture).len() == 2, "two settles")
        .await;
    shelf.fixture.wait_for_assistant_empty().await;
    let news = settle_results(&shelf.fixture)[1]["landTogether"].clone();
    assert!(
        news.as_str()
            .expect("news")
            .contains("no different model available"),
        "{news}"
    );
    assert!(shelf.batch_cards().is_empty());
    for done in [&one, &two] {
        assert!(is_open(&shelf.single_card(done.id)));
    }
    shelf.fixture.stop(assistant, crew).await;
}

async fn quick_pair() -> (Shelf, Finished, Finished) {
    let shelf = Shelf::new(CareLevel::Quick).await;
    let one = shelf.finished("Add one", "one.txt", "one\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    (shelf, one, two)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_that_moves_replaces_the_card() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two]), settle("done", &[&two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let old = shelf.wait_for_batch_card().await;
    let head = commit(&two.worktree, "more.txt", "more\n", "more");
    shelf.fixture.post_user("settle it again").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.id != old.id)
            },
            "a new card",
        )
        .await;
    let new = shelf.open_batch_card().expect("new card");
    assert!(new.body_html.contains(&head[..12]));
    assert_eq!(batch_state(&shelf.fixture, &old), BatchState::Replaced);
    assert_eq!(
        shelf
            .batch_cards()
            .iter()
            .filter(|card| is_open(card))
            .count(),
        1
    );
    assert_eq!(batch_refs(&shelf).lines().count(), 1);
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pressing_land_after_a_task_moved_lands_nothing() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    let base = shelf.main();
    commit(&two.worktree, "more.txt", "more\n", "more");
    answer(&shelf.fixture, &card, "land").await;
    let note = shelf
        .wait_for_note(one.id, "Could not land 2 tasks together")
        .await;
    assert!(
        note.body_html
            .contains(&format!("{}: the task branch moved", two.key)),
        "{}",
        note.body_html
    );
    let lines = shelf
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("The card was for landing these tasks together"))
        })
        .await;
    drop(lines);
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), base);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Refused);
    for done in [&one, &two] {
        assert!(merged_with(&shelf.fixture, done.id).is_empty());
        assert_eq!(task(&shelf.fixture, done.id).state, TaskState::Waiting);
    }
    assert!(shelf.open_batch_card().is_none());
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pressing_land_after_the_target_moved_lands_nothing() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    let own = commit(&shelf.repo, "own.txt", "own\n", "own work");
    answer(&shelf.fixture, &card, "land").await;
    let note = shelf
        .wait_for_note(one.id, "Could not land 2 tasks together")
        .await;
    assert!(note.body_html.contains("the target branch moved"));
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), own);
    assert!(shelf.open_batch_card().is_none());
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dirty_target_checkout_refuses_the_land_and_the_card_is_offered_again() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    std::fs::write(shelf.repo.join("README.md"), "edited\n").expect("edit");
    answer(&shelf.fixture, &card, "land").await;
    shelf
        .wait_for_note(one.id, "Could not land 2 tasks together")
        .await;
    let again = shelf.wait_for_batch_card().await;
    assert_ne!(again.id, card.id);
    run_git(&shelf.repo, &["checkout", "--", "README.md"]);
    answer(&shelf.fixture, &again, "land").await;
    shelf.wait_for_done(&[&one, &two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_card_made_without_a_review_does_not_land_once_the_project_asks_for_one() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    let base = shelf.main();
    shelf
        .fixture
        .store
        .writer()
        .set_project_care(shelf.fixture.project.id, CareLevel::Default)
        .await
        .expect("care");
    answer(&shelf.fixture, &card, "land").await;
    let note = shelf
        .wait_for_note(one.id, "Could not land 2 tasks together")
        .await;
    assert!(note.body_html.contains("has no matching review"));
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), base);
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn landing_one_task_alone_withdraws_the_shared_card() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    let single = shelf.single_card(two.id);
    answer(&shelf.fixture, &single, "land").await;
    shelf.wait_for_done(&[&two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), two.head);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Replaced);
    assert!(shelf.open_batch_card().is_none());
    assert_eq!(batch_refs(&shelf), "");
    assert_eq!(task(&shelf.fixture, one.id).state, TaskState::Waiting);
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discarding_or_cancelling_a_task_takes_it_off_the_shared_card() {
    let (shelf, one, two) = quick_pair().await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    let four = shelf.finished("Add four", "four.txt", "four\n").await;
    shelf.script(&[
        settle("done", &[&one, &two, &three, &four]),
        settle("cancelled", &[&two]),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together.len() == 4)
            },
            "a card for four tasks",
        )
        .await;
    answer(&shelf.fixture, &shelf.single_card(one.id), "discard").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together == [two.id, three.id, four.id])
            },
            "a card without the discarded task",
        )
        .await;
    shelf.fixture.post_user("cancel the second").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together == [three.id, four.id])
            },
            "a card without the cancelled task",
        )
        .await;
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discard_pressed_after_the_shared_land_does_not_undo_the_record() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[
        settle("done", &[&one, &two]),
        after_signal(&shelf, "pressed", steps_turn(&json!([]))),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    shelf.fixture.post_user("think for a while").await;
    wait_for_prompt(&shelf.fixture, "think for a while").await;
    let single = shelf.single_card(two.id);
    answer(&shelf.fixture, &card, "land").await;
    answer(&shelf.fixture, &single, "discard").await;
    shelf.give_signal("pressed");
    shelf.wait_for_done(&[&one, &two]).await;
    let told = wait_for_prompt(&shelf.fixture, LATE_DISCARD_PROMPT).await;
    assert!(told.contains("nothing was discarded"), "{told}");
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(
        merged_with(&shelf.fixture, two.id),
        [(card.id, two.head.clone())]
    );
    assert!(!was_discarded(&shelf.fixture, two.id));
    assert_eq!(
        refused_actions(&shelf.fixture, single.id, two.id),
        [LocalMergeAction::Discard]
    );
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_on_the_shared_card_reaches_the_assistant_with_every_landed_task() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    answer_with_note(&shelf.fixture, &card, "land", Some("now write the notes")).await;
    let lines = shelf
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("now write the notes"))
        })
        .await;
    let told = received_prompts(&lines).pop().expect("prompt");
    assert!(told.contains("crewdeck landed all the tasks on this card"));
    for done in [&one, &two] {
        assert!(told.contains(&format!("- {} ", done.key)), "{told}");
    }
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_that_changes_to_pull_requests_loses_the_card_that_lands() {
    let (shelf, one, two) = quick_pair().await;
    shelf.script(&[settle("done", &[&one, &two]), settle("done", &[&one])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    shelf
        .fixture
        .store
        .writer()
        .set_project_finish_mode(shelf.fixture.project.id, FinishMode::PullRequest)
        .await
        .expect("finish mode");
    shelf.fixture.post_user("settle one again").await;
    shelf
        .fixture
        .wait_through_steps(
            || settle_results(&shelf.fixture).len() == 3,
            "a third settle",
        )
        .await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Replaced);
    assert!(shelf.open_batch_card().is_none());
    let waiting: Vec<Task> = shelf.fixture.tasks();
    assert!(waiting.iter().all(|task| task.state == TaskState::Waiting));
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answered_shared_card_lands_although_another_task_became_ready_first() {
    let (shelf, one, two) = quick_pair().await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    shelf.script(&[
        settle("done", &[&one, &two]),
        after_signal(&shelf, "go-on", settle("done", &[&three])),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    shelf.fixture.post_user("settle the third").await;
    wait_for_prompt(&shelf.fixture, "settle the third").await;
    answer(&shelf.fixture, &card, "land").await;
    assert_eq!(settle_results(&shelf.fixture).len(), 2);
    shelf.give_signal("go-on");

    shelf.wait_for_done(&[&one, &two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(settle_results(&shelf.fixture).len(), 3);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    for done in [&one, &two] {
        assert_eq!(
            merged_with(&shelf.fixture, done.id),
            [(card.id, done.head.clone())]
        );
    }
    assert_eq!(task(&shelf.fixture, three.id).state, TaskState::Waiting);
    assert_eq!(batch_refs(&shelf), "");
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_land_after_the_first_task_was_discarded_is_refused_with_its_reason() {
    let (shelf, one, two) = quick_pair().await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    shelf.script(&[
        settle("done", &[&one, &two, &three]),
        after_signal(
            &shelf,
            "go-on",
            json!({"steps":[],"response":{"stopReason":"end_turn","usage":null}}),
        ),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together.len() == 3)
            },
            "a card for three tasks",
        )
        .await;
    let card = shelf.open_batch_card().expect("shared card");
    let single = shelf.single_card(one.id);
    let base = shelf.main();
    shelf.fixture.post_user("think for a while").await;
    wait_for_prompt(&shelf.fixture, "think for a while").await;
    answer(&shelf.fixture, &single, "discard").await;
    answer(&shelf.fixture, &card, "land").await;
    shelf.give_signal("go-on");

    let note = shelf
        .wait_for_note(one.id, "Could not land 3 tasks together")
        .await;
    assert!(
        note.body_html
            .contains("Every task on it that is not finished stays waiting"),
        "{}",
        note.body_html
    );
    let told = wait_for_prompt(
        &shelf.fixture,
        "The card was for landing these tasks together",
    )
    .await;
    assert!(
        told.contains("Reason: the tasks that can go together, or their target branch, changed"),
        "{told}"
    );
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), base);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Refused);
    assert_eq!(task(&shelf.fixture, one.id).state, TaskState::Done);
    let again = shelf.open_batch_card().expect("a card for the other tasks");
    assert_eq!(again.together, [two.id, three.id]);
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_to_a_left_out_task_keeps_the_running_combined_review() {
    let shelf = Shelf::new(CareLevel::Default).await;
    let one = shelf.finished("Add one", "shared.txt", "one\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    let clash = shelf.finished("Add clash", "shared.txt", "clash\n").await;
    install_crew_script(
        &shelf.fixture,
        &json!([immediate_turn()]),
        "opus",
        &json!([after_signal(
            &shelf,
            "go-on",
            reviewer_turn("looksGood", "they fit", &json!([]))
        )]),
        &[BUILDER, "opus"],
    );
    shelf.script(&[settle("done", &[&one, &two]), settle("done", &[&clash])]);
    let (assistant, crew) = shelf.fixture.start_with_nested_crew_state().await;
    shelf.fixture.post_user("settle them").await;
    shelf.fixture.post_user("settle the clash").await;
    shelf
        .fixture
        .wait_through_steps(
            || settle_results(&shelf.fixture).len() == 3,
            "three settles",
        )
        .await;
    assert!(shelf.batch_cards().is_empty());
    shelf.give_signal("go-on");

    let card = shelf.wait_for_batch_card().await;
    assert!(
        card.body_html
            .contains("Add clash: its changes conflict with the tasks above in shared.txt"),
        "{}",
        card.body_html
    );
    let combined = events(&shelf.fixture, one.id)
        .into_iter()
        .filter(|event| event.combined_review)
        .collect::<Vec<_>>();
    assert!(
        matches!(
            combined.iter().map(|event| &event.kind).collect::<Vec<_>>()[..],
            [
                TaskEventKind::ReviewRequested { .. },
                TaskEventKind::Reviewed { .. }
            ]
        ),
        "{combined:?}"
    );
    shelf.fixture.wait_for_assistant_empty().await;
    shelf.fixture.stop(assistant, crew).await;
}

async fn discard_first_then_land_together(settle_the_discarded_one: bool) {
    let (shelf, one, two) = quick_pair().await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    let settled = if settle_the_discarded_one { &two } else { &one };
    shelf.script(&[
        settle("done", &[&one, &two, &three]),
        after_signal(&shelf, "go-on", settle("done", &[settled])),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together.len() == 3)
            },
            "a card for three tasks",
        )
        .await;
    let card = shelf.open_batch_card().expect("shared card");
    let base = shelf.main();
    shelf.fixture.post_user("settle one again").await;
    wait_for_prompt(&shelf.fixture, "settle one again").await;
    answer(&shelf.fixture, &shelf.single_card(two.id), "discard").await;
    answer(&shelf.fixture, &card, "land").await;
    shelf.give_signal("go-on");

    let note = shelf
        .wait_for_note(one.id, "Could not land 3 tasks together")
        .await;
    assert!(
        note.body_html
            .contains(&format!("{}: Discard was chosen on its own card", two.key)),
        "{}",
        note.body_html
    );
    shelf.wait_for_done(&[&two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(shelf.main(), base);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Refused);
    assert!(
        events(&shelf.fixture, two.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalDiscarded { .. }))
    );
    assert!(ref_exists(&shelf.repo, &kept_ref(two.id)));
    for done in [&one, &three] {
        assert_eq!(task(&shelf.fixture, done.id).state, TaskState::Waiting);
    }
    let again = shelf.open_batch_card().expect("a card for the other tasks");
    assert_eq!(again.together, [one.id, three.id]);
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_a_task_never_lands_it_after_the_user_chose_discard_first() {
    discard_first_then_land_together(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_another_task_never_lands_the_one_the_user_discarded_first() {
    discard_first_then_land_together(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oldest_task_that_fits_with_no_other_is_left_out_and_the_others_land() {
    let shelf = Shelf::new(CareLevel::Quick).await;
    let mut oldest = shelf.finished("Add oldest", "two.txt", "oldest\n").await;
    oldest.head = commit(&oldest.worktree, "three.txt", "oldest\n", "And three");
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    shelf.script(&[settle("done", &[&oldest, &two, &three])]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    assert_eq!(card.together, [two.id, three.id]);
    let reason = "its changes conflict with the tasks above in three.txt and two.txt";
    assert!(
        card.body_html
            .contains(&format!("<b>{}</b> Add oldest: {reason}", oldest.key)),
        "{}",
        card.body_html
    );
    let batch = shelf
        .fixture
        .read(|reader| reader.merge_batch_on_card(card.id))
        .expect("batch");
    let left_out = batch
        .tasks
        .iter()
        .filter_map(|task| Some((task.task_id, task.left_out.as_deref()?)))
        .collect::<Vec<_>>();
    assert_eq!(left_out, [(oldest.id, reason)]);

    answer(&shelf.fixture, &card, "land").await;
    shelf.wait_for_done(&[&two, &three]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(task(&shelf.fixture, oldest.id).state, TaskState::Waiting);
    shelf.fixture.stop(assistant, crew).await;
}

struct LateDiscard {
    shelf: Shelf,
    one: Finished,
    two: Finished,
    stray: PathBuf,
    card: Card,
    base: String,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
}

impl LateDiscard {
    async fn landed(turns: impl FnOnce(&Shelf, &Finished) -> [Value; 2]) -> Self {
        let (shelf, one, two) = quick_pair().await;
        let stray = two.worktree.join("stray.txt");
        let hook = shelf.repo.join(".git").join("hooks").join("post-merge");
        std::fs::create_dir_all(hook.parent().expect("hooks folder")).expect("hooks folder");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\necho stray > '{}'\n",
                stray.to_string_lossy().replace('\\', "/")
            ),
        )
        .expect("hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))
                .expect("hook mode");
        }
        let [after_the_land, after_the_discard] = turns(&shelf, &two);
        shelf.script(&[
            settle("done", &[&one, &two]),
            after_signal(&shelf, "pressed", steps_turn(&json!([]))),
            after_the_land,
            after_the_discard,
        ]);
        let base = shelf.main();
        let (assistant, crew) = shelf.fixture.start().await;
        shelf.fixture.post_user("settle them").await;
        let card = shelf.wait_for_batch_card().await;
        shelf.fixture.post_user("think for a while").await;
        wait_for_prompt(&shelf.fixture, "think for a while").await;
        answer(&shelf.fixture, &card, "land").await;
        answer(&shelf.fixture, &shelf.single_card(two.id), "discard").await;
        shelf.give_signal("pressed");
        let told = wait_for_prompt(&shelf.fixture, "crewdeck could not finish it").await;
        assert!(
            told.contains(&format!("{}: worktree for task", two.key)),
            "{told}"
        );
        std::fs::remove_file(&hook).expect("remove hook");
        Self {
            shelf,
            one,
            two,
            stray,
            card,
            base,
            assistant,
            crew,
        }
    }

    async fn discard_refused() -> Self {
        let late = Self::landed(|shelf, two| {
            [
                steps_turn(&json!([])),
                after_signal(shelf, "ready", settle("done", &[two])),
            ]
        })
        .await;
        let told = wait_for_prompt(&late.shelf.fixture, LATE_DISCARD_PROMPT).await;
        assert!(told.contains("If it still waits"), "{told}");
        late.assert_still_waiting();
        late
    }

    fn assert_still_waiting(&self) {
        assert_eq!(
            std::fs::read_to_string(&self.stray)
                .expect("stray file")
                .trim(),
            "stray"
        );
        assert_eq!(
            task(&self.shelf.fixture, self.two.id).state,
            TaskState::Waiting
        );
        assert!(!was_discarded(&self.shelf.fixture, self.two.id));
    }

    async fn settled_again(&self) -> Value {
        self.shelf.give_signal("ready");
        self.shelf
            .fixture
            .wait_through_steps(
                || settle_results(&self.shelf.fixture).len() == 3,
                "the settle after the failed clean-up",
            )
            .await;
        settle_results(&self.shelf.fixture)[2].clone()
    }

    async fn fresh_card_after_a_rewind(&self) -> Card {
        std::fs::remove_file(&self.stray).expect("remove stray file");
        run_git(&self.shelf.repo, &["reset", "-q", "--hard", &self.base]);
        let settled = self.settled_again().await;
        assert_eq!(settled["waitingFor"], "localMerge", "{settled}");
        let fresh = self.shelf.single_card(self.two.id);
        assert!(is_open(&fresh));
        fresh
    }

    async fn assert_finished_as_merged(self) {
        self.shelf.wait_for_done(&[&self.one, &self.two]).await;
        self.shelf.fixture.wait_for_assistant_empty().await;
        assert_eq!(
            merged_with(&self.shelf.fixture, self.two.id),
            [(self.card.id, self.two.head.clone())]
        );
        assert!(!was_discarded(&self.shelf.fixture, self.two.id));
        assert!(!self.two.worktree.exists());
        run_git(
            &self.shelf.repo,
            &["merge-base", "--is-ancestor", &self.two.head, "main"],
        );
        self.stop().await;
    }

    async fn stop(self) {
        self.shelf.fixture.stop(self.assistant, self.crew).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_discard_after_a_failed_clean_up_leaves_the_task_to_finish_as_merged() {
    let late = LateDiscard::discard_refused().await;
    std::fs::remove_file(&late.stray).expect("remove stray file");
    late.settled_again().await;
    late.assert_finished_as_merged().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settling_a_landed_task_with_a_late_discard_never_discards_it() {
    let late = LateDiscard::landed(|shelf, two| {
        let step = settle("done", &[two])["steps"][0].clone();
        let wait = json!({"type":"waitForFile","path":shelf.signal("ready")});
        [
            steps_turn(&json!([step, wait, step])),
            steps_turn(&json!([])),
        ]
    })
    .await;
    late.shelf
        .fixture
        .wait_through_steps(
            || settle_results(&late.shelf.fixture).len() == 3,
            "the settle while the file is there",
        )
        .await;
    late.assert_still_waiting();
    std::fs::remove_file(&late.stray).expect("remove stray file");
    late.shelf.give_signal("ready");
    late.assert_finished_as_merged().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_card_after_the_target_was_rewound_lands_on_land() {
    let late = LateDiscard::discard_refused().await;
    let fresh = late.fresh_card_after_a_rewind().await;
    assert_eq!(late.shelf.main(), late.base);
    answer(&late.shelf.fixture, &fresh, "land").await;
    late.shelf.wait_for_done(&[&late.two]).await;
    late.shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(late.shelf.main(), late.two.head);
    assert_eq!(
        merged_with(&late.shelf.fixture, late.two.id),
        [
            (late.card.id, late.two.head.clone()),
            (fresh.id, late.two.head.clone())
        ]
    );
    late.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fresh_card_after_the_target_was_rewound_discards_on_discard() {
    let late = LateDiscard::discard_refused().await;
    let fresh = late.fresh_card_after_a_rewind().await;
    answer(&late.shelf.fixture, &fresh, "discard").await;
    late.shelf.wait_for_done(&[&late.two]).await;
    late.shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(late.shelf.main(), late.base);
    assert!(was_discarded(&late.shelf.fixture, late.two.id));
    late.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_made_after_a_failed_clean_up_gets_a_new_card_and_is_never_lost() {
    let late = LateDiscard::discard_refused().await;
    let head = commit(&late.two.worktree, "stray.txt", "stray\n", "keep it");
    let settled = late.settled_again().await;
    assert_eq!(settled["waitingFor"], "localMerge", "{settled}");
    let fresh = late.shelf.single_card(late.two.id);
    assert!(is_open(&fresh));
    assert!(
        events(&late.shelf.fixture, late.two.id)
            .iter()
            .any(|event| matches!(
                &event.kind,
                TaskEventKind::LocalMergeCardPosted { card_id, head: offered, .. }
                    if *card_id == fresh.id && *offered == head
            ))
    );
    assert_eq!(git_output(&late.two.worktree, &["rev-parse", "HEAD"]), head);
    answer(&late.shelf.fixture, &fresh, "discard").await;
    late.shelf.wait_for_done(&[&late.two]).await;
    late.shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(
        git_output(&late.shelf.repo, &["rev-parse", &kept_ref(late.two.id)]),
        head
    );
    late.stop().await;
}

const FAILS_ON_A_JOINED_COMMIT: &str = "git revert --no-commit HEAD";

pub(crate) async fn add_check(shelf: &Shelf, command: &str) {
    shelf
        .fixture
        .store
        .writer()
        .add_project_check(
            shelf.fixture.project.id,
            command.parse().expect("command"),
            30,
        )
        .await
        .expect("add check");
}

fn has_merge_card(shelf: &Shelf, id: TaskId) -> bool {
    cards(&shelf.fixture, id).iter().any(|card| {
        card.purpose == CardPurpose::Merge
            && card.together.is_empty()
            && card.offers("land")
            && is_open(card)
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tasks_that_pass_alone_but_not_together_cannot_land_together() {
    let shelf = Shelf::new(CareLevel::Quick).await;
    let one = shelf.finished("Add one", "one.txt", "one\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    add_check(&shelf, FAILS_ON_A_JOINED_COMMIT).await;
    shelf.script(&[
        settle("done", &[&one, &two]),
        settle("done", &[&one]),
        settle("done", &[&two]),
    ]);
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;

    assert_eq!(card.title, "These 2 tasks do not pass together");
    assert!(card.offers("check-again") && !card.offers("land"));
    for text in [one.key.as_str(), &two.key, "is a merge but no -m option"] {
        assert!(card.body_html.contains(text), "{text}: {}", card.body_html);
    }
    assert!(has_merge_card(&shelf, one.id) && has_merge_card(&shelf, two.id));

    let own = shelf.single_card(one.id);
    answer(&shelf.fixture, &card, "check-again").await;
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|shown| shown.id != card.id)
            },
            "the result of the second try",
        )
        .await;
    let shown = shelf.wait_for_batch_card().await;
    assert!(shown.offers("check-again"));
    assert_eq!(batch_state(&shelf.fixture, &shown), BatchState::Open);

    answer(&shelf.fixture, &own, "land").await;
    shelf.wait_for_done(&[&one]).await;
    assert_eq!(shelf.main(), one.head);
    shelf.fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_joined_commit_is_checked_before_the_shared_card_and_at_the_press() {
    let shelf = Shelf::new(CareLevel::Quick).await;
    let one = shelf.finished("Add one", "one.txt", "one\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    add_check(&shelf, "git --version").await;
    shelf.script(&[
        settle("done", &[&one, &two]),
        settle("done", &[&one]),
        settle("done", &[&two]),
    ]);
    let base = shelf.main();
    let (assistant, crew) = shelf.fixture.start().await;
    shelf.fixture.post_user("settle them").await;
    let card = shelf.wait_for_batch_card().await;
    assert!(card.offers("land"));
    assert!(
        card.body_html
            .contains("<code>git --version</code> passed in "),
        "{}",
        card.body_html
    );

    add_check(&shelf, FAILS_ON_A_JOINED_COMMIT).await;
    answer(&shelf.fixture, &card, "land").await;
    let note = shelf
        .wait_for_note(one.id, "Could not land 2 tasks together")
        .await;
    assert!(
        note.body_html.contains("has not run for commit"),
        "{}",
        note.body_html
    );
    assert_eq!(shelf.main(), base);
    shelf.fixture.stop(assistant, crew).await;
}

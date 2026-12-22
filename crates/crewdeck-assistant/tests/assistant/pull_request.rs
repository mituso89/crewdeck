use std::path::PathBuf;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_types::{
    Card, CardShape, CareLevel, FinishMode, Task, TaskEventKind, TaskId, TaskState, WorkerLocation,
};
use serde_json::{Value, json};

use crate::finish::{
    answer, answer_with_note, cards, cloud_options, cloud_work_turn, create_spawn_turn,
    crew_commit_turn, events, kept_ref, quick_fixture, ref_exists, run_git, settle_turn, task,
    wait_for_merge_card, wait_until,
};
use crate::review::{install_crew_script, reviewer_turn, wait_for_review_request};
use crate::support::{
    FakeGh, Fixture, base_script, git_output, immediate_turn, mcp_results, received_prompts,
};

const PR_URL: &str = "https://github.com/acme/demo/pull/1";

struct Started {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    gh: FakeGh,
    task: Task,
    card: Card,
}

impl Started {
    fn repo(&self) -> PathBuf {
        self.fixture.dir.path().join("repo")
    }

    fn origin(&self) -> PathBuf {
        self.fixture.dir.path().join("origin.git")
    }

    fn branch(&self) -> String {
        format!("refs/heads/crewdeck/task/{}", self.task.id)
    }

    async fn wait_done(&self) {
        wait_until(
            || task(&self.fixture, self.task.id).state == TaskState::Done,
            "the task to finish",
        )
        .await;
    }

    async fn stop(self) {
        self.fixture.stop(self.assistant, self.crew).await;
    }
}

async fn set_mode(fixture: &Fixture, mode: FinishMode) {
    fixture
        .store
        .writer()
        .set_project_finish_mode(fixture.project.id, mode)
        .await
        .expect("finish mode");
}

async fn pull_request_fixture(assistant_turns: &Value) -> (Fixture, FakeGh) {
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let mut fixture = quick_fixture(assistant_turns, &crew_turns).await;
    let gh = FakeGh::install(fixture.dir.path(), &fixture.dir.path().join("repo"));
    fixture.gh_search_path = Some(gh.search_path.clone());
    set_mode(&fixture, FinishMode::PullRequest).await;
    (fixture, gh)
}

async fn started(fixture: Fixture, gh: FakeGh) -> Started {
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (task, card) = wait_for_merge_card(&fixture).await;
    Started {
        fixture,
        assistant,
        crew,
        gh,
        task,
        card,
    }
}

async fn start() -> Started {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    started(fixture, gh).await
}

fn note(fixture: &Fixture, task_id: TaskId, title: &str) -> Option<Card> {
    cards(fixture, task_id)
        .into_iter()
        .find(|card| card.title.starts_with(title) && card.shape == CardShape::Note)
}

fn option_ids(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn settle_results(lines: &[Value]) -> Vec<Value> {
    mcp_results(lines, "settle_task")
}

#[tokio::test]
async fn finished_work_opens_a_pull_request_and_merges_only_after_the_press() {
    let started = start().await;
    let repo = started.repo();
    let head = git_output(&repo, &["rev-parse", &started.branch()]);
    let main = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    assert_eq!(
        git_output(&started.origin(), &["rev-parse", &started.branch()]),
        head
    );
    assert_eq!(
        git_output(&started.origin(), &["rev-parse", "refs/heads/main"]),
        main
    );
    assert_eq!(option_ids(&started.card), ["merge", "discard"]);
    for shown in [PR_URL, head.as_str(), "<code>main</code>", "test: passed"] {
        assert!(
            started.card.body_html.contains(shown),
            "{shown}: {}",
            started.card.body_html
        );
    }
    assert_eq!(started.gh.commands("create"), 1);
    assert_eq!(started.gh.commands("merge"), 0);

    answer(&started.fixture, &started.card, "merge").await;
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 1);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        main,
        "the user's own checkout is unchanged"
    );
    assert!(!ref_exists(&repo, &started.branch()));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        head
    );
    let worktrees = started.fixture.dir.path().join("worktrees");
    assert!(!worktrees.join(started.task.id.to_string()).exists());
    let receipt = note(&started.fixture, started.task.id, "Merged").expect("receipt");
    assert!(receipt.body_html.contains(PR_URL), "{}", receipt.body_html);
    assert!(
        receipt.body_html.contains("pull to get the merged work"),
        "{}",
        receipt.body_html
    );
    started.stop().await;
}

#[tokio::test]
async fn changing_the_setting_does_not_change_a_task_with_an_open_card() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    set_mode(&fixture, FinishMode::Land).await;
    let local = started(fixture, gh).await;
    assert_eq!(option_ids(&local.card)[0], "land");
    set_mode(&local.fixture, FinishMode::PullRequest).await;
    answer(&local.fixture, &local.card, "land").await;
    local.wait_done().await;
    assert!(
        events(&local.fixture, local.task.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    assert!(!local.gh.log.exists(), "Land here never calls gh");
    assert!(!ref_exists(&local.origin(), &local.branch()));
    local.stop().await;

    let remote = start().await;
    set_mode(&remote.fixture, FinishMode::Land).await;
    answer(&remote.fixture, &remote.card, "merge").await;
    remote.wait_done().await;
    assert_eq!(remote.gh.commands("merge"), 1);
    assert!(
        !events(&remote.fixture, remote.task.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    remote.stop().await;
}

#[tokio::test]
async fn discard_cleans_this_computer_and_leaves_github_alone() {
    let started = start().await;
    let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);

    answer(&started.fixture, &started.card, "discard").await;
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 0);
    assert_eq!(started.gh.commands("close"), 0);
    assert_eq!(started.gh.state()["prs"][0]["state"], "OPEN");
    assert_eq!(
        git_output(&started.origin(), &["rev-parse", &started.branch()]),
        head
    );
    assert!(!ref_exists(&started.repo(), &started.branch()));
    assert!(ref_exists(&started.repo(), &kept_ref(started.task.id)));
    let receipt = note(&started.fixture, started.task.id, "Discarded").expect("receipt");
    assert!(
        receipt.body_html.contains("left on GitHub") && receipt.body_html.contains(PR_URL),
        "{}",
        receipt.body_html
    );
    started.stop().await;
}

#[tokio::test]
async fn a_refused_press_tells_the_user_and_the_assistant_and_keeps_the_task_open() {
    let started = start().await;
    started.gh.set_pr("isDraft", Value::from(true));

    answer(&started.fixture, &started.card, "merge").await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("crewdeck could not finish it"))
        })
        .await;

    let prompts = received_prompts(&lines);
    let prompt = prompts.last().expect("refusal prompt");
    assert!(prompt.contains("is a draft"), "{prompt}");
    assert!(prompt.contains("never rebase"), "{prompt}");
    assert_eq!(started.gh.commands("merge"), 0);
    assert_eq!(
        task(&started.fixture, started.task.id).state,
        TaskState::Waiting
    );
    let shown = note(&started.fixture, started.task.id, "Not merged").expect("note card");
    assert!(
        shown.body_html.contains("is a draft"),
        "{}",
        shown.body_html
    );
    let open = started
        .fixture
        .store
        .reader()
        .expect("reader")
        .open_decisions(started.task.id)
        .expect("open cards");
    assert_eq!(open.len(), 1);
    assert_eq!(option_ids(&open[0]), ["check-again", "discard"]);
    started.stop().await;
}

#[tokio::test]
async fn an_unclear_merge_is_reported_with_the_link_and_not_sent_again() {
    let started = start().await;
    started.gh.set("mergeMode", Value::from("answerIsLost"));

    answer(&started.fixture, &started.card, "merge").await;
    wait_until(
        || note(&started.fixture, started.task.id, "Not merged").is_some(),
        "the unclear note",
    )
    .await;

    let open = started
        .fixture
        .store
        .reader()
        .expect("reader")
        .open_decisions(started.task.id)
        .expect("open cards");
    assert_eq!(option_ids(&open[0]), ["check-again", "discard"]);
    assert!(open[0].body_html.contains(PR_URL));
    answer(&started.fixture, &open[0], "check-again").await;
    wait_until(
        || {
            started
                .fixture
                .store
                .reader()
                .expect("reader")
                .open_decisions(started.task.id)
                .expect("open cards")
                .first()
                .is_some_and(|card| card.id != open[0].id)
        },
        "a fresh card",
    )
    .await;
    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn a_pull_request_merged_on_github_finishes_the_task_by_itself() {
    let (mut fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    fixture.pull_request_poll = Duration::from_millis(100);
    let started = started(fixture, gh).await;

    started.gh.set_pr("state", Value::from("MERGED"));
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 0);
    assert!(note(&started.fixture, started.task.id, "Merged").is_some());
    assert!(
        started
            .fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(started.task.id)
            .expect("open cards")
            .is_empty()
    );
    started.stop().await;
}

#[tokio::test]
async fn a_project_without_a_github_origin_is_told_so_and_the_task_stays_open() {
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let fixture = quick_fixture(
        &json!([create_spawn_turn(), settle_turn(), immediate_turn()]),
        &crew_turns,
    )
    .await;
    set_mode(&fixture, FinishMode::PullRequest).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| !settle_results(lines).is_empty())
        .await;

    let result = settle_results(&lines).remove(0).to_string();
    assert!(
        result.contains("not a repository on github.com"),
        "{result}"
    );
    let open = fixture.tasks().remove(0);
    assert_ne!(open.state, TaskState::Done);
    assert!(cards(&fixture, open.id).is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn nothing_reaches_github_before_the_independent_review() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    install_crew_script(
        &fixture,
        &json!([crew_commit_turn(), immediate_turn()]),
        "opus",
        &json!([reviewer_turn("looksGood", "no problems", &json!([]))]),
        &["swe-2-1-medium", "opus"],
    );
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    wait_until(|| !fixture.tasks().is_empty(), "the task").await;
    let task_id = fixture.tasks()[0].id;

    wait_for_review_request(&fixture, task_id).await;

    assert!(!gh.log.exists(), "gh was called before the review");
    let origin = fixture.dir.path().join("origin.git");
    let branches = git_output(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(branches, "refs/heads/main");

    let (_, card) = wait_for_merge_card(&fixture).await;
    assert!(
        card.body_html.starts_with("<p>Review: looks good"),
        "{}",
        card.body_html
    );
    answer(&fixture, &card, "merge").await;
    wait_until(
        || task(&fixture, task_id).state == TaskState::Done,
        "the reviewed task to finish",
    )
    .await;
    assert_eq!(gh.commands("merge"), 1);
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_branch_a_cloud_worker_already_pushed_becomes_the_pull_request() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    fixture
        .store
        .writer()
        .set_project_worker_location(fixture.project.id, WorkerLocation::Cloud)
        .await
        .expect("cloud location");
    let repo = fixture.dir.path().join("repo");
    run_git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.pushurl",
            "https://github.com/acme/refused.git",
        ],
    );
    let mut crew_script = base_script(
        "crew-session",
        &json!([
            cloud_work_turn(&fixture),
            immediate_turn(),
            immediate_turn()
        ]),
    );
    crew_script["configOptions"] = cloud_options();
    crew_script["configOptions"][0]["options"] = json!([{"value":"acme/demo","name":"acme/demo"}]);
    fixture.replace_crew_script(&crew_script);

    let started = started(fixture, gh).await;

    assert_eq!(started.gh.commands("create"), 1);
    answer(&started.fixture, &started.card, "merge").await;
    started.wait_done().await;
    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn a_note_on_the_press_reaches_the_assistant_with_the_outcome() {
    let started = start().await;

    answer_with_note(&started.fixture, &started.card, "merge", Some("ship it")).await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("ship it"))
        })
        .await;

    let prompts = received_prompts(&lines);
    let prompt = prompts.last().expect("outcome prompt");
    assert!(prompt.contains("is merged on GitHub"), "{prompt}");
    assert!(prompt.contains("they need to pull"), "{prompt}");
    started.stop().await;
}

use std::path::{Path, PathBuf};

use axum::http::Method;
use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_store::BatchState;
use crewdeck_types::{CareLevel, FinishMode, TaskState};
use serde_json::{Value, json};

use crate::azure::FakeAzure;
use crate::batch::{Finished, Shelf, batch_state, settle};
use crate::finish::{
    answer, answer_with_note, create_spawn_turn, crew_commit_turn, quick_fixture, run_git,
    settle_turn, task, wait_for_merge_card, wait_until,
};
use crate::gitlab::FakeGitLab;
use crate::pull_request::{note, set_mode};
use crate::support::{Fixture, git_output, immediate_turn, read_log_lines, received_prompts};

async fn finish_fixture() -> Fixture {
    let turns = json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    quick_fixture(&turns, &crew_turns).await
}

async fn gitlab_fixture() -> (Fixture, FakeGitLab) {
    let mut fixture = finish_fixture().await;
    let gitlab = connect_gitlab(&mut fixture).await;
    (fixture, gitlab)
}

async fn azure_fixture() -> (Fixture, FakeAzure) {
    let mut fixture = finish_fixture().await;
    let azure = connect_azure(&mut fixture).await;
    (fixture, azure)
}

fn bare_remote(fixture: &Fixture) -> PathBuf {
    let dir = fixture.dir.path();
    run_git(dir, &["init", "-q", "--bare", "origin.git"]);
    dir.join("origin.git")
}

async fn use_origin(fixture: &mut Fixture, remote: &Path, origin: &str) {
    let repo = fixture.dir.path().join("repo");
    run_git(&repo, &["remote", "add", "origin", origin]);
    let instead = format!("url.{}.insteadOf", remote.display());
    run_git(&repo, &["config", &instead, origin]);
    run_git(&repo, &["push", "-q", "origin", "main"]);
    fixture.gh_search_path = Some("".into());
    set_mode(fixture, FinishMode::PullRequest).await;
}

async fn connect_gitlab(fixture: &mut Fixture) -> FakeGitLab {
    let remote = bare_remote(fixture);
    let gitlab = FakeGitLab::start(remote.clone()).await;
    use_origin(fixture, &remote, &gitlab.origin()).await;
    fixture.keys = gitlab.connect(&fixture.store).await;
    gitlab
}

async fn connect_azure(fixture: &mut Fixture) -> FakeAzure {
    let remote = bare_remote(fixture);
    let azure = FakeAzure::start(remote.clone()).await;
    use_origin(fixture, &remote, &azure.origin()).await;
    fixture.keys = azure.connect(&fixture.store).await;
    azure
}

struct Pair {
    shelf: Shelf,
    gitlab: FakeGitLab,
    one: Finished,
    two: Finished,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
}

impl Pair {
    async fn settled(merge_method: Option<Value>) -> Self {
        let mut shelf = Shelf::new(CareLevel::Quick).await;
        let gitlab = connect_gitlab(&mut shelf.fixture).await;
        {
            let mut script = gitlab.script();
            let project = script.project.as_object_mut().expect("project");
            match merge_method {
                Some(method) => project.insert("merge_method".to_owned(), method),
                None => project.remove("merge_method"),
            };
        }
        let one = shelf.finished("Add one", "one.txt", "one\n").await;
        let two = shelf.finished("Add two", "two.txt", "two\n").await;
        shelf.script(&[settle("done", &[&one, &two])]);
        let (assistant, crew) = shelf.fixture.start().await;
        shelf.fixture.post_user("settle them").await;
        Self {
            shelf,
            gitlab,
            one,
            two,
            assistant,
            crew,
        }
    }

    async fn stop(self) {
        self.shelf.fixture.stop(self.assistant, self.crew).await;
    }
}

fn assert_only_gitlab_words(text: &str) {
    assert!(!text.contains("GitHub"), "{text}");
    assert!(!text.to_lowercase().contains("pull request"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gitlab_task_goes_from_the_message_to_the_merged_request() {
    let (fixture, gitlab) = gitlab_fixture().await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (opened, card) = wait_for_merge_card(&fixture).await;
    assert!(
        card.body_html.contains("Merge request !7"),
        "{}",
        card.body_html
    );

    answer_with_note(&fixture, &card, "merge", Some("thank you")).await;
    wait_until(
        || task(&fixture, opened.id).state == TaskState::Done,
        "the merged task to finish",
    )
    .await;
    assert_eq!(gitlab.calls(&Method::PUT, "/merge").len(), 1);
    let receipt = note(&fixture, opened.id, "Merged").expect("receipt");
    for shown in [
        "The merge request is merged on GitLab at commit",
        "Merge request address, to copy into a browser",
        "The branch on GitLab was not deleted by crewdeck.",
    ] {
        assert!(
            receipt.body_html.contains(shown),
            "{shown}: {}",
            receipt.body_html
        );
    }
    wait_until(
        || {
            received_prompts(&read_log_lines(&fixture.assistant_log))
                .iter()
                .any(|prompt| prompt.contains(&format!("Merge request: {}", gitlab.request_url())))
        },
        "the assistant to hear about the merge",
    )
    .await;
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discard_leaves_the_merge_request_on_gitlab() {
    let (fixture, gitlab) = gitlab_fixture().await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (opened, card) = wait_for_merge_card(&fixture).await;
    answer(&fixture, &card, "discard").await;
    wait_until(
        || task(&fixture, opened.id).state == TaskState::Done,
        "the discarded task to finish",
    )
    .await;
    assert!(gitlab.calls(&Method::PUT, "/merge").is_empty());
    let receipt = note(&fixture, opened.id, "Discarded").expect("receipt");
    assert!(
        receipt
            .body_html
            .contains("The merge request and its branch were left on GitLab as they are."),
        "{}",
        receipt.body_html
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_press_merges_two_merge_requests_that_start_from_the_current_target() {
    let pair = Pair::settled(Some(json!("merge"))).await;
    let Pair {
        shelf,
        gitlab,
        one,
        two,
        ..
    } = &pair;
    let card = shelf.wait_for_batch_card().await;
    assert_eq!(card.title, "Merge these 2 merge requests?");
    assert_eq!(card.together, [one.id, two.id]);
    for text in ["Add one · merge request !7", "Add two · merge request !8"] {
        assert!(card.body_html.contains(text), "{text}: {}", card.body_html);
    }
    assert_only_gitlab_words(&card.body_html);
    assert!(gitlab.calls(&Method::PUT, "/merge").is_empty());

    answer(&shelf.fixture, &card, "merge").await;
    shelf.wait_for_done(&[one, two]).await;
    shelf.fixture.wait_for_assistant_empty().await;

    let merged = gitlab
        .calls(&Method::PUT, "/merge")
        .iter()
        .map(|call| call.body["sha"].as_str().expect("sha").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(merged, [one.head.as_str(), two.head.as_str()]);
    let origin = shelf.fixture.dir.path().join("origin.git");
    assert_eq!(
        git_output(&origin, &["ls-tree", "--name-only", "refs/heads/main"]),
        "README.md\none.txt\ntwo.txt"
    );
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    for done in [one, two] {
        assert!(note(&shelf.fixture, done.id, "main has other changes too").is_none());
    }
    pair.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gitlab_project_that_may_want_current_branches_gets_no_shared_card() {
    let wants_current = "only when its branch is up to date with main";
    let not_known = "crewdeck does not know whether GitLab merges a merge request into main";
    for (method, reason) in [
        (Some(json!("rebase_merge")), wants_current),
        (Some(json!("ff")), wants_current),
        (Some(json!("a_new_method")), not_known),
        (None, not_known),
    ] {
        let pair = Pair::settled(method.clone()).await;
        let Pair {
            shelf,
            gitlab,
            one,
            two,
            ..
        } = &pair;
        let kept_apart = shelf
            .wait_for_note(one.id, "No shared card for merge requests into main")
            .await;
        let body = &kept_apart.body_html;
        assert!(body.contains(reason), "{method:?}: {body}");
        assert!(!body.contains("your account"), "{method:?}: {body}");
        assert_only_gitlab_words(body);
        assert!(shelf.batch_cards().is_empty(), "{method:?}");
        for done in [one, two] {
            let own = shelf.single_card(done.id);
            assert!(own.offers("merge"), "{method:?}: {own:?}");
        }
        assert!(gitlab.calls(&Method::PUT, "/merge").is_empty());
        pair.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_azure_devops_task_goes_from_the_message_to_the_merged_pull_request() {
    let (fixture, azure) = azure_fixture().await;
    azure.lock().commit_statuses =
        vec![json!({ "id": 1, "state": "succeeded", "context": { "name": "ci" } })];
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (opened, card) = wait_for_merge_card(&fixture).await;
    assert!(
        card.body_html.contains("Pull request !7"),
        "{}",
        card.body_html
    );

    answer(&fixture, &card, "merge").await;
    wait_until(
        || task(&fixture, opened.id).state == TaskState::Done,
        "the merged task to finish",
    )
    .await;
    assert_eq!(azure.lock().completions.len(), 1);
    let receipt = note(&fixture, opened.id, "Merged").expect("receipt");
    for shown in [
        "The pull request is merged on Azure DevOps at commit",
        "The branch on Azure DevOps was not deleted by crewdeck.",
    ] {
        assert!(
            receipt.body_html.contains(shown),
            "{shown}: {}",
            receipt.body_html
        );
    }
    fixture.stop(assistant, crew).await;
}

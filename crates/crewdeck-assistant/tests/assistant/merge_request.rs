use axum::http::Method;
use crewdeck_types::{FinishMode, TaskState};
use serde_json::json;

use crate::finish::{
    answer, answer_with_note, create_spawn_turn, crew_commit_turn, quick_fixture, run_git,
    settle_turn, task, wait_for_merge_card, wait_until,
};
use crate::gitlab::FakeGitLab;
use crate::pull_request::{note, set_mode};
use crate::support::{Fixture, immediate_turn, read_log_lines, received_prompts};

async fn gitlab_fixture() -> (Fixture, FakeGitLab) {
    let turns = json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let mut fixture = quick_fixture(&turns, &crew_turns).await;
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    let remote = dir.join("origin.git");
    run_git(dir, &["init", "-q", "--bare", "origin.git"]);
    let gitlab = FakeGitLab::start(remote.clone()).await;
    let origin = gitlab.origin();
    run_git(&repo, &["remote", "add", "origin", &origin]);
    let instead = format!("url.{}.insteadOf", remote.display());
    run_git(&repo, &["config", &instead, &origin]);
    run_git(&repo, &["push", "-q", "origin", "main"]);
    fixture.gh_search_path = Some("".into());
    fixture.keys = gitlab.connect(&fixture.store).await;
    set_mode(&fixture, FinishMode::PullRequest).await;
    (fixture, gitlab)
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

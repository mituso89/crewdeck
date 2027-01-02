use crewdeck_acp::AcpRuntime;
use crewdeck_crew::{CrewSupervisor, Error};
use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_types::{SavedStart, TaskId};
use serde_json::json;

use crate::cloud::run_git;
use crate::support::{Fixture, immediate_turn, spawn_and_wait};

async fn refusals(
    fixture: &Fixture,
    ordinary: &CrewSupervisor<AcpRuntime>,
    task_id: TaskId,
) -> [Error; 2] {
    let taken_over = fixture.supervisor_after_take_over();
    let request = || fixture.spawn_request_for(task_id, "go on");
    let there = ordinary.spawn(request()).await.expect_err("no commits");
    let here = taken_over.spawn(request()).await.expect_err("no commits");
    taken_over.shutdown().await;
    [there, here]
}

fn assert_only_the_taken_over_one_explains([there, here]: &[Error; 2], task_id: TaskId) {
    assert!(matches!(there, Error::Worktree { .. }), "{there:?}");
    assert!(
        matches!(here, Error::CommitsNotHere(named) if *named == task_id),
        "{here:?}"
    );
    assert!(here.to_string().contains("cannot start again here"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_whose_commits_did_not_come_along_is_refused_in_plain_words() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(session.id).await.expect("closed");
    let repo = fixture.dir.path().join("repo");
    let worktrees = fixture.dir.path().join("worktrees");
    let worktree = worktrees.join(fixture.task.id.to_string());

    let moved_away = fixture.dir.path().join("moved-away");
    std::fs::rename(&worktree, &moved_away).expect("the folder is gone");
    let refused = refusals(&fixture, &supervisor, fixture.task.id).await;
    assert!(
        refused
            .iter()
            .all(|error| matches!(error, Error::Worktree { .. })),
        "the commits are still on the task branch: {refused:?}"
    );

    std::fs::rename(&moved_away, &worktree).expect("the folder is back");
    let git = Git::new(repo, worktrees);
    let worktree = git.open_worktree(fixture.task.id).await.expect("worktree");
    git.discard(&worktree, DiscardUncommitted::Yes)
        .await
        .expect("discard");
    let refused = refusals(&fixture, &supervisor, fixture.task.id).await;
    assert_only_the_taken_over_one_explains(&refused, fixture.task.id);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_whose_saved_commits_did_not_come_along_is_refused_in_plain_words() {
    let fixture = Fixture::new(&json!([])).await;
    let repo = fixture.dir.path().join("repo");
    let main = run_git(&repo, &["rev-parse", "main"]);
    let tree = format!("{main}^{{tree}}");
    let identity = [
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.invalid",
    ];
    let commit = |message: &str| {
        let mut args = identity.to_vec();
        args.extend(["commit-tree", "-p", &main, "-m", message, &tree]);
        run_git(&repo, &args)
    };
    let (saved, other) = (commit("saved"), commit("other"));
    let (task, _) = fixture
        .store
        .writer()
        .start_task_again(SavedStart {
            from_task_id: fixture.task.id,
            base: "main".to_owned(),
            head: saved.clone(),
            start: saved,
        })
        .await
        .expect("start again");
    let supervisor = fixture.supervisor();

    let missing = refusals(&fixture, &supervisor, task.id).await;
    assert_only_the_taken_over_one_explains(&missing, task.id);
    let kept = format!("refs/crewdeck/kept/{}", fixture.task.id);
    run_git(&repo, &["update-ref", &kept, &other]);
    let changed = refusals(&fixture, &supervisor, task.id).await;
    assert_only_the_taken_over_one_explains(&changed, task.id);
    fixture.stop(supervisor).await;
}

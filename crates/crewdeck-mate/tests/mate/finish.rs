use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_crew::CrewSupervisor;
use crewdeck_mate::FirstMate;
use crewdeck_types::{
    Card, CardShape, SessionState, Task, TaskEvent, TaskEventKind, TaskId, TaskState,
};
use serde_json::{Value, json};

use crate::support::{Fixture, git_output, immediate_turn};

const WAIT: Duration = Duration::from_secs(10);

fn create_spawn_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"create hello.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn settle_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"hello.txt was committed"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_commit_turn() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
            {"type":"run","program":"git","args":["add","hello.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add hello.txt"
            ]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed hello.txt"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

struct StartedMerge {
    fixture: Fixture,
    mate: FirstMate,
    crew: CrewSupervisor<AcpRuntime>,
    task: Task,
    card: Card,
    head: String,
    branch: String,
    base_head: String,
}

async fn start_merge_card() -> StartedMerge {
    let mate_turns = json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let fixture = Fixture::new(&mate_turns, &crew_turns).await;
    let (mate, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (task, card) = wait_for_merge_card(&fixture).await;
    let branch = format!("crewdeck/task/{}", task.id);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", &branch]);
    let base_head = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    StartedMerge {
        fixture,
        mate,
        crew,
        task,
        card,
        head,
        branch,
        base_head,
    }
}

async fn wait_for_merge_card(fixture: &Fixture) -> (Task, Card) {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(task) = fixture.tasks().first() {
                let cards = fixture
                    .store
                    .reader()
                    .expect("reader")
                    .cards(task.id)
                    .expect("cards");
                if task.state == TaskState::Waiting
                    && let Some(card) = cards.iter().find(|card| {
                        card.title == format!("Merge {}?", task.title)
                            && matches!(card.shape, CardShape::Decision { .. })
                    })
                {
                    return (task.clone(), card.clone());
                }
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("timed out waiting for the local merge card")
}

async fn wait_until(mut check: impl FnMut() -> bool, what: &str) {
    tokio::time::timeout(WAIT, async {
        loop {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

async fn answer(fixture: &Fixture, card: &Card, choice: &str) {
    fixture
        .store
        .writer()
        .answer_decision(card.id, choice, None)
        .await
        .expect("answer local merge card");
}

fn events(fixture: &Fixture, task_id: TaskId) -> Vec<TaskEvent> {
    fixture
        .store
        .reader()
        .expect("reader")
        .events(task_id)
        .expect("events")
}

fn cards(fixture: &Fixture, task_id: TaskId) -> Vec<Card> {
    fixture
        .store
        .reader()
        .expect("reader")
        .cards(task_id)
        .expect("cards")
}

fn task(fixture: &Fixture, task_id: TaskId) -> Task {
    fixture
        .store
        .reader()
        .expect("reader")
        .task(task_id)
        .expect("task query")
        .expect("task")
}

fn ref_exists(repo: &Path, reference: &str) -> bool {
    Command::new("git")
        .current_dir(repo)
        .args(["show-ref", "--verify", "--quiet", reference])
        .status()
        .expect("git show-ref")
        .success()
}

fn session_worktree(started: &StartedMerge) -> PathBuf {
    let session = started
        .fixture
        .sessions(started.task.id)
        .into_iter()
        .next()
        .expect("crew session");
    PathBuf::from(session.worktree_path.expect("worktree path"))
}

async fn stop_started(started: StartedMerge) {
    let StartedMerge {
        fixture,
        mate,
        crew,
        ..
    } = started;
    fixture.stop(mate, crew).await;
}

#[tokio::test]
async fn finished_work_posts_a_merge_card_and_land_merges_and_cleans_it() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);

    let CardShape::Decision { options, .. } = &started.card.shape else {
        panic!("local merge card is not a decision");
    };
    let option_ids = options
        .iter()
        .map(|option| option.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(option_ids, vec!["land", "discard", "keep"]);
    assert_eq!(options[0].label, "Land");
    assert_eq!(options[1].label, "Discard");
    assert_eq!(options[2].label, "Keep for later");
    assert!(options[0].recommended);
    let body = &started.card.body_html;
    assert!(body.contains("The crewmate finished this work"), "{body}");
    assert!(
        body.contains("What changed: 1 commit touching 1 file"),
        "{body}"
    );
    assert!(body.contains("Add hello.txt"), "{body}");
    assert!(
        body.contains(&format!("branch <code>{}</code>", started.branch)),
        "{body}"
    );
    assert!(body.contains("+1 -0"), "{body}");
    assert!(
        body.contains(&format!("head <code>{}</code>", &started.head[..12])),
        "{body}"
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);

    answer(fixture, &started.card, "land").await;
    wait_until(
        || {
            task(fixture, started.task.id).state == TaskState::Done
                && events(fixture, started.task.id)
                    .iter()
                    .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
        },
        "the clean land to finish",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("hello.txt")).unwrap(),
        "hello\n"
    );
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert!(!ref_exists(
        &repo,
        &format!("refs/crewdeck/kept/{}", started.task.id)
    ));
    let sessions = fixture.sessions(started.task.id);
    assert_eq!(sessions[0].state, SessionState::Closed);
    let task_events = events(fixture, started.task.id);
    let merged = task_events.iter().find_map(|event| match &event.kind {
        TaskEventKind::LocalMerged {
            card_id,
            branch,
            base,
            head,
        } => Some((card_id, branch, base, head)),
        _ => None,
    });
    assert_eq!(
        merged,
        Some((
            &started.card.id,
            &started.branch,
            &"main".to_owned(),
            &started.head
        ))
    );
    let receipts = cards(fixture, started.task.id);
    let receipt = receipts
        .iter()
        .find(|card| card.title == format!("Merged: {}", started.task.title))
        .expect("merged receipt");
    assert!(
        receipt.body_html.contains("fast-forwarded"),
        "{}",
        receipt.body_html
    );

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_when_the_target_checkout_is_dirty() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(repo.join("dirty.txt"), "do not touch\n").unwrap();

    answer(fixture, &started.card, "land").await;
    wait_until(
        || {
            task(fixture, started.task.id).state == TaskState::Waiting
                && events(fixture, started.task.id)
                    .iter()
                    .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
                && cards(fixture, started.task.id)
                    .iter()
                    .any(|card| card.title == format!("Could not merge {}", started.task.title))
        },
        "the dirty-target refusal",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(!repo.join("hello.txt").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("dirty.txt")).unwrap(),
        "do not touch\n"
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert!(worktree.is_dir());
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Active
    );
    let refusal = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused { reason, .. } => Some(reason),
            _ => None,
        })
        .expect("refusal event");
    assert!(refusal.contains("uncommitted changes"), "{refusal}");
    let note = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Could not merge {}", started.task.title))
        .expect("refusal note");
    assert!(
        note.body_html.contains("uncommitted changes"),
        "{}",
        note.body_html
    );
    fixture
        .store
        .writer()
        .acknowledge_note(note.id)
        .await
        .expect("acknowledge refusal note");
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_when_the_target_branch_diverged() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("base.txt"), "base moved\n").unwrap();
    git_output(&repo, &["add", "base.txt"]);
    git_output(&repo, &["commit", "-m", "base moves"]);
    let moved_base = git_output(&repo, &["rev-parse", "refs/heads/main"]);

    answer(fixture, &started.card, "land").await;
    wait_until(
        || {
            task(fixture, started.task.id).state == TaskState::Waiting
                && events(fixture, started.task.id)
                    .iter()
                    .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
        },
        "the diverged-target refusal",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        moved_base
    );
    assert!(!repo.join("hello.txt").exists());
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Active
    );
    let refusal = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused { reason, .. } => Some(reason),
            _ => None,
        })
        .expect("refusal event");
    assert!(refusal.contains("not a fast-forward"), "{refusal}");

    stop_started(started).await;
}

#[tokio::test]
async fn discard_keeps_a_recoverable_ref_and_the_receipt_names_it() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let kept = format!("refs/crewdeck/kept/{}", started.task.id);
    std::fs::write(worktree.join("scratch.txt"), "not committed\n").unwrap();

    answer(fixture, &started.card, "discard").await;
    wait_until(
        || {
            task(fixture, started.task.id).state == TaskState::Done
                && events(fixture, started.task.id)
                    .iter()
                    .any(|event| matches!(event.kind, TaskEventKind::LocalDiscarded { .. }))
        },
        "the discard to finish",
    )
    .await;

    assert_eq!(git_output(&repo, &["rev-parse", &kept]), started.head);
    assert_eq!(
        git_output(&repo, &["show", &format!("{kept}:hello.txt")]),
        "hello"
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Closed
    );
    let discarded = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalDiscarded {
                card_id,
                head,
                kept_ref,
                ..
            } => Some((card_id, head, kept_ref)),
            _ => None,
        })
        .expect("discarded event");
    assert_eq!(
        discarded,
        (started.card.id, started.head.clone(), Some(kept.clone()))
    );
    let receipt = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Discarded: {}", started.task.title))
        .expect("discard receipt");
    assert!(receipt.body_html.contains(&kept), "{}", receipt.body_html);

    stop_started(started).await;
}

#[tokio::test]
async fn keep_for_later_leaves_the_waiting_task_worktree_and_branch() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);

    answer(fixture, &started.card, "keep").await;
    fixture.wait_for_first_mate_empty().await;

    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert!(worktree.is_dir());
    assert_eq!(
        std::fs::read_to_string(worktree.join("hello.txt")).unwrap(),
        "hello\n"
    );
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert_eq!(
        git_output(&repo, &["rev-parse", &started.branch]),
        started.head
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(!ref_exists(
        &repo,
        &format!("refs/crewdeck/kept/{}", started.task.id)
    ));
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Active
    );
    assert!(events(fixture, started.task.id).iter().all(|event| {
        !matches!(
            event.kind,
            TaskEventKind::LocalMerged { .. }
                | TaskEventKind::LocalDiscarded { .. }
                | TaskEventKind::LocalMergeRefused { .. }
        )
    }));

    stop_started(started).await;
}

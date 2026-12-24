use std::path::PathBuf;

use crate::spawn::{record_builder, review_spawn};
use crate::support::{Fixture, immediate_turn, wait_for_turn};
use crewdeck_acp::AcpRuntime;
use crewdeck_crew::{CrewSupervisor, ReviewSpawn, SpawnRequest};
use crewdeck_types::{AgentKind, AgentSession, AgentSessionId, TaskState};
use serde_json::{Value, json};

const CLAUDE_SESSION: &str = "7176963d-3183-4d73-9c05-5e849a2367b2";

struct Review {
    fixture: Fixture,
    supervisor: CrewSupervisor<AcpRuntime>,
    session: AgentSession,
    folder: PathBuf,
}

async fn claude_review() -> Review {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    fixture
        .store
        .writer()
        .transition_task(fixture.task.id, TaskState::Running, None)
        .await
        .expect("run task");
    record_builder(&fixture).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn_reviewer(ReviewSpawn {
            reviewer_agent: AgentKind::Claude,
            ..review_spawn(&fixture, "main".to_owned())
        })
        .await
        .expect("spawn reviewer");
    wait_for_turn(&mut events, session.id).await;
    let cwd = std::env::temp_dir()
        .canonicalize()
        .expect("canonical temp dir")
        .join(format!("crewdeck-review-{}", session.id));
    let folder = claude_folder(&fixture, &cwd.to_string_lossy());
    Review {
        fixture,
        supervisor,
        session,
        folder,
    }
}

fn claude_folder(fixture: &Fixture, cwd: &str) -> PathBuf {
    fixture
        .claude_dir()
        .join("projects")
        .join(cwd.replace(|letter: char| !letter.is_ascii_alphanumeric(), "-"))
}

fn save_tool_result(folder: &std::path::Path) {
    let results = folder.join(CLAUDE_SESSION).join("tool-results");
    std::fs::create_dir_all(&results).expect("tool results dir");
    std::fs::write(results.join("toolu_1.txt"), "big").expect("tool result");
}

fn started_sessions(fixture: &Fixture, method: &str) -> Vec<Value> {
    fixture
        .log_lines()
        .into_iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == method)
        .map(|line| line["message"]["params"]["_meta"]["claudeCode"]["options"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_claude_review_leaves_no_folder_and_another_review_keeps_its_own() {
    let review = claude_review().await;
    let other = review
        .folder
        .with_file_name(format!("-tmp-crewdeck-review-{}", AgentSessionId::new()));
    save_tool_result(&review.folder);
    save_tool_result(&other);
    for options in started_sessions(&review.fixture, "session/new") {
        assert_eq!(options["persistSession"], json!(false));
    }

    review
        .supervisor
        .close(review.session.id)
        .await
        .expect("close reviewer");

    assert!(!review.folder.exists());
    assert!(other.join(CLAUDE_SESSION).is_dir());
    review.fixture.stop(review.supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_closes_even_when_its_claude_folder_holds_something_else() {
    let review = claude_review().await;
    save_tool_result(&review.folder);
    let note = review.folder.join("notes.txt");
    std::fs::write(&note, "mine").expect("note");

    review
        .supervisor
        .close(review.session.id)
        .await
        .expect("close reviewer");

    assert!(note.is_file());
    assert!(review.folder.join(CLAUDE_SESSION).is_dir());
    review.fixture.stop(review.supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_during_a_claude_review_leaves_no_folder() {
    let review = claude_review().await;
    save_tool_result(&review.folder);

    review.supervisor.shutdown().await;

    assert!(!review.folder.exists());
    review.fixture.store.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_start_removes_the_folder_of_a_claude_review_that_crashed() {
    let Review {
        fixture,
        supervisor,
        folder,
        ..
    } = claude_review().await;
    save_tool_result(&folder);
    let (fixture, supervisor) = fixture.crash(supervisor).await;
    assert!(folder.is_dir());

    supervisor
        .reconcile_reviewers_at_startup()
        .await
        .expect("reconcile reviewers");

    assert!(!folder.exists());
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_builder_keeps_its_folder_for_a_later_resume() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.task.project_id, AgentKind::Claude)
        .await
        .expect("set crew agent");
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(SpawnRequest {
            mode: None,
            ..fixture.spawn_request("open")
        })
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let cwd = session.worktree_path.clone().expect("worktree");
    let transcript = claude_folder(&fixture, &cwd).join(format!("{CLAUDE_SESSION}.jsonl"));
    std::fs::create_dir_all(transcript.parent().expect("folder")).expect("claude folder");
    std::fs::write(&transcript, "{}\n").expect("transcript");
    save_tool_result(transcript.parent().expect("folder"));

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    supervisor.resume_all().await.expect("resume");

    assert!(transcript.is_file());
    assert!(transcript.with_extension("").join("tool-results").is_dir());
    for method in ["session/new", "session/load"] {
        let started = started_sessions(&fixture, method);
        assert_eq!(started.len(), 1, "{method}");
        assert_eq!(started[0].get("persistSession"), None, "{method}");
    }
    fixture.stop(supervisor).await;
}

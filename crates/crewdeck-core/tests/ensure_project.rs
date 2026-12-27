use std::process::Command;
use std::sync::Arc;

use crewdeck_store::{NewAgentSession, Store};
use crewdeck_types::{AgentSessionId, ReviewRequest, SessionRole, SessionState};

#[tokio::test]
async fn registering_the_same_repository_twice_returns_the_same_project() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("nested")).unwrap();
    let init = Command::new("git")
        .current_dir(&repo)
        .args(["init", "-b", "main"])
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());

    let first = crewdeck_core::ensure_project(&store, &repo).await.unwrap();
    let second = crewdeck_core::ensure_project(&store, &repo.join("nested"))
        .await
        .unwrap();

    let root = Command::new("git")
        .current_dir(&repo)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .unwrap();
    assert!(
        root.status.success(),
        "{}",
        String::from_utf8_lossy(&root.stderr)
    );
    let root = String::from_utf8_lossy(&root.stdout).trim().to_owned();
    assert_eq!(first.id, second.id);
    assert_eq!(first.repo_path, root);
    assert_eq!(first.name, "repo");
    store.close().await;
}

#[tokio::test]
async fn a_path_outside_a_repository_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());

    let error = crewdeck_core::ensure_project(&store, &outside)
        .await
        .unwrap_err();

    assert!(
        error.message.contains("not inside a git repository"),
        "{error:?}"
    );
    assert!(store.reader().unwrap().projects().unwrap().is_empty());
    store.close().await;
}

#[tokio::test]
async fn assistant_startup_marks_an_open_review_session_dead_before_starting() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let project = store
        .writer()
        .create_project(
            "demo",
            dir.path().join("repo").to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
    let task = store
        .writer()
        .create_task(project.id, "work", "brief")
        .await
        .unwrap();
    store
        .writer()
        .record_session(
            NewAgentSession {
                id: AgentSessionId::new(),
                task_id: task.id,
                agent: crewdeck_types::AgentKind::Devin,
                model: Some("swe-2-1-medium".to_owned()),
                mode: None,
                acp_session_id: "builder-acp".to_owned(),
                worktree_path: None,
                role: SessionRole::Builder,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            "opening prompt".to_owned(),
        )
        .await
        .unwrap();
    let session_id = AgentSessionId::new();
    store
        .writer()
        .record_review_session(
            NewAgentSession {
                id: session_id,
                task_id: task.id,
                agent: crewdeck_types::AgentKind::Devin,
                model: Some("opus".to_owned()),
                mode: None,
                acp_session_id: "review-acp".to_owned(),
                worktree_path: Some(
                    data.join("worktrees")
                        .join("reviews")
                        .join(session_id.to_string())
                        .to_string_lossy()
                        .into_owned(),
                ),
                role: SessionRole::Reviewer,
                worker_location: crewdeck_types::WorkerLocation::Local,
            },
            ReviewRequest {
                head: "head".to_owned(),
                base: "base".to_owned(),
                builder_model: Some("swe-2-1-medium".to_owned()),
                reviewer_model: "opus".to_owned(),
                asked_model: None,
            },
        )
        .await
        .unwrap();
    let mut profile = crewdeck_acp::AgentProfile::devin();
    profile.launch.program = dir.path().join("missing-devin");
    let seat = crewdeck_core::start_assistant(
        Arc::clone(&store),
        &data,
        crewdeck_acp::AcpRuntime::new(profile.clone()),
        crewdeck_core::CrewRuntimes::new([crewdeck_core::CrewRuntime {
            runtime: crewdeck_acp::AcpRuntime::new(profile),
            builder_model: Some("swe-2".to_owned()),
        }]),
    )
    .await;

    let session = store
        .reader()
        .unwrap()
        .session(session_id)
        .unwrap()
        .unwrap();
    assert_eq!(session.state, SessionState::Dead);
    assert!(seat.down_reason().is_some());
    seat.shutdown().await;
    store.close().await;
}

#[tokio::test]
async fn a_start_removes_copies_of_git_settings_that_a_crash_left() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let left = data.join("git-settings").join("git-left");
    std::fs::create_dir_all(left.join("common")).unwrap();
    std::fs::write(left.join("common").join("config"), "").unwrap();
    let store = Arc::new(Store::open(data.join("crewdeck.db")).unwrap());
    let mut profile = crewdeck_acp::AgentProfile::devin();
    profile.launch.program = dir.path().join("missing-devin");

    let seat = crewdeck_core::start_assistant(
        Arc::clone(&store),
        &data,
        crewdeck_acp::AcpRuntime::new(profile.clone()),
        crewdeck_core::CrewRuntimes::new([crewdeck_core::CrewRuntime {
            runtime: crewdeck_acp::AcpRuntime::new(profile),
            builder_model: Some("swe-2".to_owned()),
        }]),
    )
    .await;

    assert!(!left.exists());
    seat.shutdown().await;
    store.close().await;
}

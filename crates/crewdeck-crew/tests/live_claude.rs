#![expect(clippy::expect_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::{AcpRuntime, AgentProfile};
use crewdeck_crew::{
    AgentLoginCredentials, CrewConfig, CrewRuntime, CrewRuntimes, CrewSupervisor, SpawnRequest,
};
use crewdeck_mcp::McpServer;
use crewdeck_store::Store;
use crewdeck_types::{AgentKind, CardShape};

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "uses the real signed-in Claude agent"]
async fn a_live_claude_builder_creates_and_commits_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).expect("repo dir");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "crewdeck live test"]);
    git(
        &repo,
        &["config", "user.email", "crewdeck-live@example.test"],
    );
    std::fs::write(repo.join("README.md"), "live\n").expect("readme");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-q", "-m", "initial"]);
    let data = dir.path().join("data");
    std::fs::create_dir(&data).expect("data dir");
    let store = Arc::new(Store::open(data.join("crewdeck.db")).expect("store"));
    let project = store
        .writer()
        .create_project("live", repo.to_string_lossy().into_owned())
        .await
        .expect("project");
    let project = store
        .writer()
        .set_project_crew_agent(project.id, AgentKind::Claude)
        .await
        .expect("claude project");
    let task = store
        .writer()
        .create_task(project.id, "live claude", "brief")
        .await
        .expect("task");
    let mcp = Arc::new(McpServer::start(Arc::clone(&store)).await.expect("mcp"));
    let supervisor = CrewSupervisor::new(
        Arc::clone(&store),
        Arc::clone(&mcp),
        CrewRuntimes::new([CrewRuntime {
            runtime: AcpRuntime::new(AgentProfile::claude()),
            builder_model: Some("opus".to_owned()),
        }]),
        CrewConfig {
            worktrees_dir: data.join("worktrees"),
            state_dir: data.join("agent-state"),
            data_dir: data.clone(),
            credentials: Arc::new(AgentLoginCredentials),
        },
    );

    let session = supervisor
        .spawn(SpawnRequest {
            task_id: task.id,
            base: "main".to_owned(),
            mode: Some("default".to_owned()),
            prompt: "Create crewdeck-live-claude.txt with exactly the line `claude was here`, then commit it with the commit message `live claude proof`. Do not ask questions.".to_owned(),
        })
        .await
        .expect("spawn live claude");
    assert_eq!(session.agent, AgentKind::Claude);
    assert_eq!(session.model, "opus");
    let worktree = data.join("worktrees").join(task.id.to_string());
    let proof = worktree.join("crewdeck-live-claude.txt");
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    while std::time::Instant::now() < deadline {
        let cards = {
            let store = Arc::clone(&store);
            tokio::task::spawn_blocking(move || {
                store
                    .reader()
                    .and_then(|reader| reader.open_decisions(task.id))
            })
            .await
            .expect("read cards task")
            .expect("read cards")
        };
        for card in cards {
            if matches!(card.shape, CardShape::Decision { answer: None, .. }) {
                store
                    .writer()
                    .answer_decision(card.id, "allow", None)
                    .await
                    .expect("allow live permission");
            }
        }
        if proof.exists() {
            let committed = Command::new("git")
                .current_dir(&worktree)
                .args(["log", "-1", "--format=%s"])
                .output()
                .expect("git log");
            if committed.status.success()
                && String::from_utf8_lossy(&committed.stdout).trim() == "live claude proof"
            {
                supervisor.shutdown().await;
                store.close().await;
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    supervisor.shutdown().await;
    store.close().await;
    panic!("live Claude did not create and commit the proof file within 180 seconds");
}

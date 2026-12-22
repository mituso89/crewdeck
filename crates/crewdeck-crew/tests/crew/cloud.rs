use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_crew::CrewEvent;
use crewdeck_types::{InboxMessageBody, SessionState, WorkerLocation};
use serde_json::{Value, json};

use crate::support::{Fixture, immediate_turn, received_prompts, spawn_and_wait};

pub fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn cloud_config_options(repo_id: &str) -> Value {
    json!([
        {"id":"repos","name":"Repositories","type":"select","currentValue":"","options":[{"value":repo_id,"name":repo_id}]},
        {"id":"devin_version","name":"Devin version","type":"select","currentValue":"devin-2-5","options":[{"value":"devin-2-5","name":"devin-2-5"}]}
    ])
}

pub fn cloud_script(turns: &Value, repo_id: &str) -> Value {
    json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":"fake-cloud-session"},
        "configOptions": cloud_config_options(repo_id),
        "sessionLoad": {"requirePrompt": true},
        "turns": turns
    })
}

pub struct CloudRepo {
    pub origin: PathBuf,
    pub repo_id: String,
}

pub fn connect_cloud_origin(fixture: &Fixture) -> CloudRepo {
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    let origin = dir.join("origin.git");
    run_git(dir, &["init", "-q", "--bare", "origin.git"]);
    run_git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    let origin_text = origin.to_string_lossy().into_owned();
    run_git(
        &repo,
        &[
            "config",
            &format!("url.{origin_text}.insteadOf"),
            "https://github.com/owner/repo.git",
        ],
    );
    run_git(&repo, &["push", "-q", "origin", "main"]);
    CloudRepo {
        origin,
        repo_id: "owner/repo".to_owned(),
    }
}

pub async fn make_cloud_project(fixture: &Fixture) -> CloudRepo {
    let cloud = connect_cloud_origin(fixture);
    fixture
        .store
        .writer()
        .set_project_worker_location(fixture.task.project_id, WorkerLocation::Cloud)
        .await
        .expect("worker location");
    cloud
}

fn cloud_vm_turn(dir: &Path, origin: &Path, branch: &str) -> Value {
    let vm = dir.join("vm");
    let vm_text = vm.to_string_lossy().into_owned();
    let origin_text = origin.to_string_lossy().into_owned();
    json!({
        "steps":[
            {"type":"run","cwd":dir.to_string_lossy(),"program":"git","args":["clone","-q",origin_text,&vm_text]},
            {"type":"run","cwd":&vm_text,"program":"git","args":["config","user.email","cloud@example.test"]},
            {"type":"run","cwd":&vm_text,"program":"git","args":["config","user.name","cloud"]},
            {"type":"run","cwd":&vm_text,"program":"git","args":["checkout","-q","-b",branch,"origin/main"]},
            {"type":"writeFile","cwd":&vm_text,"path":"cloud.txt","contents":"cloud work\n"},
            {"type":"run","cwd":&vm_text,"program":"git","args":["add","cloud.txt"]},
            {"type":"run","cwd":&vm_text,"program":"git","args":["commit","-q","-m","cloud work"]},
            {"type":"run","cwd":&vm_text,"program":"git","args":["push","-q","origin",branch]},
            {"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"cloud work done"}}}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_report_text(message: &crewdeck_types::InboxMessage) -> Option<&str> {
    match &message.body {
        InboxMessageBody::CrewReport { report, .. } => Some(report),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_spawn_syncs_pushed_work_into_the_task_worktree() {
    let task_branch_holder = json!([]);
    let fixture = Fixture::new(&task_branch_holder).await;
    let branch = format!("crewdeck/task/{}", fixture.task.id);
    let cloud = make_cloud_project(&fixture).await;
    let turn = cloud_vm_turn(fixture.dir.path(), &cloud.origin, &branch);
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));

    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    assert_eq!(session.worker_location, WorkerLocation::Cloud);
    assert_eq!(session.model, "devin-2-5");

    let pushed = run_git(&cloud.origin, &["rev-parse", &branch]);
    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(fixture.task.id.to_string());
    let head = run_git(&worktree, &["rev-parse", "HEAD"]);
    assert_eq!(head, pushed, "the task worktree gained the cloud commit");
    assert_eq!(
        std::fs::read_to_string(worktree.join("cloud.txt")).expect("cloud file"),
        "cloud work\n"
    );

    let message = fixture
        .wait_for_assistant(|message| crew_report_text(message).is_some())
        .await;
    let report = crew_report_text(&message).expect("crew report");
    let short: String = pushed.chars().take(12).collect();
    assert!(
        report.contains(&format!(
            "crewdeck fetched {branch} at {short} into the task worktree."
        )),
        "{report}"
    );
    assert!(report.contains("cloud work done"), "{report}");

    let prompts = received_prompts(&fixture.log_lines());
    let opening = prompts.first().expect("opening prompt");
    assert!(
        opening.starts_with("You work in Devin's cloud on repo owner/repo;"),
        "{opening}"
    );
    assert!(opening.contains("start from commit"), "{opening}");
    assert!(opening.contains("(branch main)"), "{opening}");
    assert!(
        opening.contains(&format!("create branch `{branch}`")),
        "{opening}"
    );
    assert!(opening.contains("push it to origin"), "{opening}");
    assert!(opening.contains("do not open a pull request"), "{opening}");
    assert!(opening.ends_with("open"), "{opening}");

    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_spawn_is_refused_until_the_base_is_pushed() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("unpushed.txt"), "unpushed\n").expect("write unpushed");
    run_git(&repo, &["add", "unpushed.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "unpushed"]);

    let supervisor = fixture.supervisor();
    let error = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect_err("spawn must be refused");
    let message = error.to_string();
    assert!(message.contains("push main to origin first"), "{message}");

    run_git(&repo, &["push", "-q", "origin", "main"]);
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    assert_eq!(session.worker_location, WorkerLocation::Cloud);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_sessions_report_unchanged_when_nothing_was_pushed() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let branch = format!("crewdeck/task/{}", fixture.task.id);
    let message = fixture
        .wait_for_assistant(|message| crew_report_text(message).is_some())
        .await;
    let report = crew_report_text(&message).expect("crew report");
    assert!(
        report.contains(&format!(
            "The cloud worker did not push {branch}; nothing came back."
        )),
        "{report}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_recovery_after_restart_keeps_the_cloud_launch() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    let (resumed_id, result) = results.into_iter().next().expect("resume result");
    assert_eq!(resumed_id, session.id);
    let row = crate::support::resumed(result);
    assert_eq!(row.state, SessionState::Active);

    let lines = fixture.log_lines();
    let starts: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "start")
        .collect();
    assert_eq!(starts.len(), 2, "a new agent process started");
    let argv: Vec<&str> = starts[1]["argv"]
        .as_array()
        .expect("argv")
        .iter()
        .map(|part| part.as_str().expect("argv part"))
        .collect();
    let tail = &argv[argv.len() - 2..];
    assert_eq!(tail, ["acp", "--cloud"], "recovered launch: {argv:?}");
    assert!(
        !argv.contains(&"--config"),
        "recovered cloud launch must not pass --config: {argv:?}"
    );
    let loads = lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/load")
        .count();
    assert_eq!(loads, 1, "the session was loaded, not started fresh");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_spawn_does_not_pass_mcp_servers() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let lines = fixture.log_lines();
    let new_session = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .expect("session/new");
    let servers = new_session["message"]["params"]["mcpServers"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(servers, 0, "cloud sessions must not receive MCP servers");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spawns a real Devin cloud session; set CREWDECK_CLOUD_TEST_REPO to a clone whose origin is connected to your Devin organization"]
async fn live_cloud_worker_pushes_and_crewdeck_fetches() {
    let repo = std::env::var("CREWDECK_CLOUD_TEST_REPO").unwrap_or_else(|_| {
        panic!(
            "set CREWDECK_CLOUD_TEST_REPO to the path of a local clone whose origin is a repository connected to your Devin organization"
        )
    });
    let repo = PathBuf::from(repo);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = std::sync::Arc::new(
        crewdeck_store::Store::open(dir.path().join("crewdeck.db")).expect("store"),
    );
    let project = store
        .writer()
        .create_project("cloud-live", repo.to_string_lossy().into_owned())
        .await
        .expect("project");
    store
        .writer()
        .set_project_worker_location(project.id, WorkerLocation::Cloud)
        .await
        .expect("cloud location");
    let task = store
        .writer()
        .create_task(project.id, "cloud probe", "brief")
        .await
        .expect("task");
    let mcp = std::sync::Arc::new(
        crewdeck_mcp::McpServer::start(std::sync::Arc::clone(&store))
            .await
            .expect("mcp"),
    );
    let supervisor = crewdeck_crew::CrewSupervisor::new(
        std::sync::Arc::clone(&store),
        std::sync::Arc::clone(&mcp),
        crewdeck_acp::AcpRuntime::new(crewdeck_acp::AgentProfile::devin()),
        crewdeck_crew::CrewConfig {
            worktrees_dir: dir.path().join("worktrees"),
            state_dir: dir.path().join("agent-state"),
            data_dir: dir.path().to_path_buf(),
        },
    );
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(crewdeck_crew::SpawnRequest {
            task_id: task.id,
            base: "main".to_owned(),
            model: "ignored-for-cloud".to_owned(),
            mode: None,
            prompt: "add a file CLOUD_PROBE.md with one line".to_owned(),
        })
        .await
        .expect("spawn cloud builder");

    tokio::time::timeout(std::time::Duration::from_secs(30 * 60), async {
        loop {
            let event = events.recv().await.expect("crew events");
            if matches!(
                event,
                CrewEvent::TurnEnded { session_id, .. } if session_id == session.id
            ) {
                break;
            }
        }
    })
    .await
    .expect("the cloud worker did not finish a turn within 30 minutes");

    let worktree = dir.path().join("worktrees").join(task.id.to_string());
    let head = run_git(&worktree, &["rev-parse", "HEAD"]);
    let base = run_git(&worktree, &["rev-parse", "refs/heads/main"]);
    assert_ne!(head, base, "the task worktree gained a cloud commit");
    supervisor.shutdown().await;
}

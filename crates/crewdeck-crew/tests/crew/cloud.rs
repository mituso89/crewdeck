use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crewdeck_crew::{CloudReloadAnswer, CrewEvent, CrewSupervisor};
use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_store::{ExitGuard, Leaving, LocalMergeCardDetails, StaysHere};
use crewdeck_types::{
    AgentSession, Card, CardShape, DecisionOption, InboxMessageBody, SavedStart, SessionState,
    TaskEventKind, TaskState, WorkerLocation,
};
use serde_json::{Value, json};

use crate::support::{
    Fixture, base_script, immediate_turn, methods, received_prompts, spawn_and_wait,
};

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
        "sessionNew": {"sessionId":"fake-cloud-session-{unique}"},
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
    assert_eq!(session.model, crewdeck_types::UNKNOWN_MODEL);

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
async fn a_base_rewritten_after_a_refusal_is_the_new_start() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let repo = fixture.dir.path().join("repo");
    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "unpushed"]);
    let refused = run_git(&repo, &["rev-parse", "HEAD"]);
    let supervisor = fixture.supervisor();
    supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect_err("the base is not pushed");
    run_git(
        &repo,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "rewritten",
        ],
    );
    run_git(&repo, &["push", "-q", "origin", "main"]);
    let rewritten = run_git(&repo, &["rev-parse", "HEAD"]);

    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let worktree = PathBuf::from(session.worktree_path.expect("worktree"));
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), rewritten);
    let prompts = received_prompts(&fixture.log_lines());
    assert!(prompts[0].contains(&rewritten), "{}", prompts[0]);
    assert!(!prompts[0].contains(&refused), "{}", prompts[0]);
    fixture.stop(supervisor).await;
}

async fn spawn_on_main_after_an_unpushed_base_was_refused(location: WorkerLocation) {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let repo = fixture.dir.path().join("repo");
    let main = run_git(&repo, &["rev-parse", "main"]);
    run_git(&repo, &["checkout", "-q", "-b", "feature-x"]);
    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "feature"]);
    let supervisor = fixture.supervisor();
    let mut request = fixture.spawn_request("open");
    request.base = "feature-x".to_owned();
    let refused = supervisor
        .spawn(request)
        .await
        .expect_err("feature-x is not pushed")
        .to_string();
    assert!(
        refused.contains("push feature-x to origin first"),
        "{refused}"
    );

    if location == WorkerLocation::Local {
        fixture
            .store
            .writer()
            .set_project_worker_location(fixture.task.project_id, location)
            .await
            .expect("worker location");
        fixture.rewrite_script(&base_script(&json!([immediate_turn()])));
    }
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    assert_eq!(session.worker_location, location);
    let worktree = PathBuf::from(session.worktree_path.expect("worktree"));
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), main);
    let reopened = Git::new(repo, fixture.dir.path().join("worktrees"))
        .open_worktree(fixture.task.id)
        .await
        .expect("task worktree");
    assert_eq!(reopened.base, "main");
    if location == WorkerLocation::Cloud {
        let prompts = received_prompts(&fixture.log_lines());
        assert!(prompts[0].contains("(branch main)"), "{}", prompts[0]);
        assert!(prompts[0].contains(&main), "{}", prompts[0]);
    }
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_worker_starts_on_the_new_base_after_a_refused_one() {
    spawn_on_main_after_an_unpushed_base_was_refused(WorkerLocation::Cloud).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_worker_starts_on_the_new_base_after_a_refused_cloud_one() {
    spawn_on_main_after_an_unpushed_base_was_refused(WorkerLocation::Local).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_cloud_worker_continues_the_task_branch() {
    let fixture = Fixture::new(&json!([])).await;
    let branch = format!("crewdeck/task/{}", fixture.task.id);
    let cloud = make_cloud_project(&fixture).await;
    let turn = cloud_vm_turn(fixture.dir.path(), &cloud.origin, &branch);
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(first.id).await.expect("close");
    let pushed = run_git(&cloud.origin, &["rev-parse", &branch]);

    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    spawn_and_wait(&fixture, &supervisor, &mut events, "go on").await;
    let prompts = received_prompts(&fixture.log_lines());
    let prompt = prompts.last().expect("second opening prompt");
    assert!(prompt.contains(&pushed), "{prompt}");
    assert!(prompt.contains("already exists on origin"), "{prompt}");
    assert!(!prompt.contains("create branch"), "{prompt}");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unpushed_task_commits_stop_a_cloud_worker() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let local = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(local.id).await.expect("close");
    let worktree = PathBuf::from(local.worktree_path.expect("worktree"));
    run_git(
        &worktree,
        &["commit", "-q", "--allow-empty", "-m", "local work"],
    );
    make_cloud_project(&fixture).await;
    let error = supervisor
        .spawn(fixture.spawn_request("go on"))
        .await
        .expect_err("the local commits are not on origin")
        .to_string();
    let branch = format!("crewdeck/task/{}", fixture.task.id);
    assert!(
        error.contains(&format!("push {branch} to origin first")),
        "{error}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_cloud_worker_starts_on_the_rebase_crewdeck_asked_for() {
    let fixture = Fixture::new(&json!([])).await;
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    let vm = dir.join("vm");
    let branch = format!("crewdeck/task/{}", fixture.task.id);
    let cloud = make_cloud_project(&fixture).await;
    let turn = cloud_vm_turn(dir, &cloud.origin, &branch);
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(first.id).await.expect("close");
    let worktree = PathBuf::from(first.worktree_path.expect("worktree"));
    let before = run_git(&worktree, &["rev-parse", "HEAD"]);

    run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "moved"]);
    run_git(&repo, &["push", "-q", "origin", "main"]);
    let moved = run_git(&repo, &["rev-parse", "HEAD"]);
    run_git(&vm, &["fetch", "-q", "origin"]);
    run_git(&vm, &["rebase", "-q", "origin/main"]);
    run_git(&vm, &["push", "-q", "--force", "origin", &branch]);
    let rebased = run_git(&cloud.origin, &["rev-parse", &branch]);
    assert_ne!(rebased, before);

    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let refused = supervisor
        .spawn(fixture.spawn_request("go on"))
        .await
        .expect_err("crewdeck did not ask for this rewrite")
        .to_string();
    assert!(refused.contains("did not ask for"), "{refused}");
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), before);

    let post_card = async |base: &str| {
        fixture
            .store
            .writer()
            .emit_local_merge_card(
                fixture.task.id,
                "Merge?",
                "<p>rebase needed</p>",
                CardShape::Decision {
                    options: vec![DecisionOption {
                        id: "discard".to_owned(),
                        label: "Discard".to_owned(),
                        recommended: false,
                    }],
                    answer: None,
                    expired_at_ms: None,
                },
                LocalMergeCardDetails {
                    branch: branch.clone(),
                    base: base.to_owned(),
                    base_head: moved.clone(),
                    head: before.clone(),
                },
            )
            .await
            .expect("card");
    };
    post_card("test/integration").await;
    let refused = supervisor
        .spawn(fixture.spawn_request("go on"))
        .await
        .expect_err("a card for the second target asks for no rebase")
        .to_string();
    assert!(refused.contains("did not ask for"), "{refused}");
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), before);

    post_card("main").await;
    spawn_and_wait(&fixture, &supervisor, &mut events, "go on").await;
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), rebased);
    let kept = Git::kept_ref(fixture.task.id);
    assert_eq!(run_git(&repo, &["rev-parse", &kept]), before);
    let prompts = received_prompts(&fixture.log_lines());
    let prompt = prompts.last().expect("second opening prompt");
    assert!(prompt.contains(&rebased), "{prompt}");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_fetch_reports_why_origin_could_not_be_read() {
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    let missing = fixture.dir.path().join("missing.git");
    let turn = json!({
        "steps":[{"type":"run","program":"git","args":["remote","set-url","origin",missing.to_string_lossy()]}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let message = fixture
        .wait_for_assistant(|message| crew_report_text(message).is_some())
        .await;
    let report = crew_report_text(&message).expect("crew report");
    assert!(report.contains("could not fetch"), "{report}");
    assert!(report.contains("missing.git"), "{report}");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_worker_starts_on_cloud_work_that_was_not_fetched_yet() {
    let fixture = Fixture::new(&json!([])).await;
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    let branch = format!("crewdeck/task/{}", fixture.task.id);
    let cloud = make_cloud_project(&fixture).await;
    let mut turn = cloud_vm_turn(dir, &cloud.origin, &branch);
    turn["steps"].as_array_mut().expect("steps").push(json!({
        "type":"run",
        "cwd":repo.to_string_lossy(),
        "program":"git",
        "args":["remote","set-url","origin",dir.join("missing.git").to_string_lossy()]
    }));
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let first = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor.close(first.id).await.expect("close");
    let worktree = PathBuf::from(first.worktree_path.expect("worktree"));
    let pushed = run_git(&cloud.origin, &["rev-parse", &branch]);
    assert_ne!(run_git(&worktree, &["rev-parse", "HEAD"]), pushed);

    fixture
        .store
        .writer()
        .set_project_worker_location(fixture.task.project_id, WorkerLocation::Local)
        .await
        .expect("worker location");
    let local_turn = json!({
        "steps":[{"type":"run","program":"git","args":["branch","seen-by-local-worker","HEAD"]}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    fixture.rewrite_script(&base_script(&json!([local_turn])));
    let refused = supervisor
        .spawn(fixture.spawn_request("go on"))
        .await
        .expect_err("the pushed work cannot be fetched")
        .to_string();
    assert!(
        refused.contains(&format!("could not fetch the task branch {branch}")),
        "{refused}"
    );

    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
    let second = spawn_and_wait(&fixture, &supervisor, &mut events, "go on").await;
    assert_eq!(second.worker_location, WorkerLocation::Local);
    assert_eq!(
        run_git(&repo, &["rev-parse", "seen-by-local-worker"]),
        pushed
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_worker_stopped_for_its_origin_says_what_is_wrong_with_it() {
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let repo = fixture.dir.path().join("repo");
    run_git(
        &repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://git.example.test/owner/repo.git",
        ],
    );
    supervisor.resume_all().await.expect("resume all");
    let message = fixture
        .wait_for_assistant(|message| matches!(message.body, InboxMessageBody::SessionDied { .. }))
        .await;
    let InboxMessageBody::SessionDied { reason, .. } = message.body else {
        panic!("the worker must be reported as stopped");
    };
    assert!(reason.contains("git.example.test"), "{reason}");
    fixture.stop(supervisor).await;
}

fn reload_cards(fixture: &Fixture) -> Vec<Card> {
    fixture
        .store
        .reader()
        .expect("reader")
        .cards(fixture.task.id)
        .expect("cards")
}

async fn restart_with_unreachable_cloud_worker() -> (
    Fixture,
    CrewSupervisor<crewdeck_acp::AcpRuntime>,
    AgentSession,
    Value,
) {
    let turn = json!({
        "steps":[{"type":"sleepMs","ms":60_000}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");
    fixture
        .wait_for_log(|lines| !received_prompts(lines).is_empty())
        .await;
    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let reachable = cloud_script(&json!([immediate_turn()]), &cloud.repo_id);
    let mut unreachable = reachable.clone();
    unreachable["sessionLoad"] = json!({"error":{"code":-32016,"message":"Session not found"}});
    fixture.rewrite_script(&unreachable);
    supervisor
        .recover_after_restart()
        .await
        .expect("recovery pass");
    (fixture, supervisor, session, reachable)
}

fn new_sessions(fixture: &Fixture) -> usize {
    methods(&fixture.log_lines())
        .iter()
        .filter(|method| *method == "session/new")
        .count()
}

async fn answer_reload(
    fixture: &Fixture,
    supervisor: &CrewSupervisor<crewdeck_acp::AcpRuntime>,
    card: &Card,
    option: &str,
) -> CloudReloadAnswer {
    fixture
        .store
        .writer()
        .answer_decision(card.id, option, None)
        .await
        .expect("answer");
    supervisor
        .answer_cloud_reload(card.id)
        .await
        .expect("carry out the answer")
        .expect("a cloud reload card")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_cloud_worker_asks_the_user_and_can_be_retried() {
    let (fixture, supervisor, session, reachable) = restart_with_unreachable_cloud_worker().await;
    assert_eq!(new_sessions(&fixture), 1, "no second cloud session starts");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    let cards = reload_cards(&fixture);
    assert_eq!(cards.len(), 1);
    let CardShape::Decision { options, .. } = &cards[0].shape else {
        panic!("the card must ask for a decision");
    };
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["retry", "newWorker", "stop"]);

    supervisor
        .recover(session.id)
        .await
        .expect_err("still unreachable");
    assert_eq!(reload_cards(&fixture).len(), 1, "one open card is enough");

    let outcome = answer_reload(&fixture, &supervisor, &cards[0], "retry").await;
    let CloudReloadAnswer::StillUnreachable { reason } = outcome else {
        panic!("the worker is still unreachable: {outcome:?}");
    };
    assert!(reason.contains("Session not found"), "{reason}");
    let cards = reload_cards(&fixture);
    assert_eq!(cards.len(), 2, "a failed retry asks again");
    let open = cards
        .iter()
        .find(|card| card.resolved_at_ms.is_none())
        .expect("open card");

    let mut found = reachable;
    found["sessionLoad"] = json!({});
    fixture.rewrite_script(&found);
    let outcome = answer_reload(&fixture, &supervisor, open, "retry").await;
    assert_eq!(outcome, CloudReloadAnswer::Reached);
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    assert_eq!(new_sessions(&fixture), 1);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovered_cloud_worker_expires_its_open_card() {
    let (fixture, supervisor, session, mut found) = restart_with_unreachable_cloud_worker().await;
    found["sessionLoad"] = json!({});
    fixture.rewrite_script(&found);
    supervisor.recover(session.id).await.expect("recovered");
    let card = reload_cards(&fixture).remove(0);
    assert!(matches!(
        card.shape,
        CardShape::Decision {
            expired_at_ms: Some(_),
            ..
        }
    ));
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_cloud_worker_starts_only_after_the_user_asks() {
    let (fixture, supervisor, session, reachable) = restart_with_unreachable_cloud_worker().await;
    let card = reload_cards(&fixture).remove(0);
    let outcome = answer_reload(&fixture, &supervisor, &card, "newWorker").await;
    assert_eq!(outcome, CloudReloadAnswer::ClosedForNewWorker);
    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    assert_eq!(new_sessions(&fixture), 1);

    fixture.rewrite_script(&reachable);
    let mut events = supervisor.subscribe();
    let next = spawn_and_wait(&fixture, &supervisor, &mut events, "go on").await;
    assert_ne!(next.id, session.id);
    assert_eq!(new_sessions(&fixture), 2);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_closes_the_unreachable_cloud_worker() {
    let (fixture, supervisor, session, _) = restart_with_unreachable_cloud_worker().await;
    let card = reload_cards(&fixture).remove(0);
    let outcome = answer_reload(&fixture, &supervisor, &card, "stop").await;
    assert_eq!(outcome, CloudReloadAnswer::Stopped);
    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    assert_eq!(new_sessions(&fixture), 1);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_does_not_wait_for_a_hung_origin() {
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    let repo = fixture.dir.path().join("repo");
    let repo_text = repo.to_string_lossy().into_owned();
    let marker = fixture.dir.path().join("ssh-started");
    let hang = format!(
        "touch '{}'; sleep 20; :",
        marker.to_string_lossy().replace('\\', "/")
    );
    let turn = json!({
        "steps":[
            {"type":"run","cwd":&repo_text,"program":"git","args":["config","core.sshCommand",hang]},
            {"type":"run","cwd":&repo_text,"program":"git","args":["config","remote.origin.url","ssh://git@github.com/owner/repo.git"]}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    supervisor
        .spawn(fixture.spawn_request("open"))
        .await
        .expect("spawn");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the fetch started");

    tokio::time::timeout(std::time::Duration::from_secs(10), supervisor.shutdown())
        .await
        .expect("shutdown must not wait for origin");
    let messages = fixture.assistant_messages();
    let report = messages
        .iter()
        .find_map(crew_report_text)
        .expect("the turn is still reported");
    assert!(report.contains("still on origin"), "{report}");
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
    let store =
        Arc::new(crewdeck_store::Store::open(dir.path().join("crewdeck.db")).expect("store"));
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
    let mcp = Arc::new(
        crewdeck_mcp::McpServer::start(Arc::clone(&store))
            .await
            .expect("mcp"),
    );
    let supervisor = CrewSupervisor::new(
        Arc::clone(&store),
        Arc::clone(&mcp),
        crewdeck_crew::CrewRuntimes::new([crewdeck_crew::CrewRuntime {
            runtime: crewdeck_acp::AcpRuntime::new(crewdeck_acp::AgentProfile::devin()),
            builder_model: Some("ignored-for-cloud".to_owned()),
        }]),
        crewdeck_crew::CrewConfig {
            worktrees_dir: dir.path().join("worktrees"),
            state_dir: dir.path().join("agent-state"),
            data_dir: dir.path().to_path_buf(),
            taken_over_in: None,
        },
    );
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(crewdeck_crew::SpawnRequest {
            task_id: task.id,
            base: "main".to_owned(),
            mode: None,
            prompt: "add a file CLOUD_PROBE.md with one line".to_owned(),
            attachments: Vec::new(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_from_saved_work_runs_on_this_computer_even_in_a_cloud_project() {
    let fixture = Fixture::new(&json!([immediate_turn()])).await;
    make_cloud_project(&fixture).await;
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    let main = run_git(&repo, &["rev-parse", "main"]);
    let git = Git::new(repo.clone(), dir.join("old-worktrees"));
    let old = git
        .create_worktree(fixture.task.id, "main")
        .await
        .expect("old worktree");
    std::fs::write(old.path.join("notes.txt"), "unfinished\n").expect("edit");
    let saved_head = git
        .discard(&old, DiscardUncommitted::Yes)
        .await
        .expect("discard")
        .saved_head;
    let (task, _) = fixture
        .store
        .writer()
        .start_task_again(SavedStart {
            from_task_id: fixture.task.id,
            base: "main".to_owned(),
            head: main.clone(),
            start: saved_head.clone(),
        })
        .await
        .expect("start again");

    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request_for(task.id, "open"))
        .await
        .expect("spawn");

    assert_eq!(session.worker_location, WorkerLocation::Local);
    let worktree = PathBuf::from(session.worktree_path.expect("worktree path"));
    assert_eq!(run_git(&worktree, &["rev-parse", "HEAD"]), saved_head);
    assert_eq!(
        std::fs::read_to_string(worktree.join("notes.txt")).expect("notes"),
        "unfinished\n"
    );
    assert_eq!(run_git(&repo, &["rev-parse", "main"]), main);
    fixture.stop(supervisor).await;
}

#[derive(Debug, Default)]
struct Laptop {
    is_heard: AtomicBool,
}

impl Laptop {
    fn unheard(fixture: &Fixture) -> Arc<Self> {
        let laptop = Arc::new(Self::default());
        let guard = Arc::clone(&laptop);
        fixture.store.guard_exit(guard);
        laptop
    }

    async fn is_heard_now(&self, fixture: &Fixture) {
        self.is_heard.store(true, Ordering::Release);
        let writer = fixture.store.writer();
        writer.let_tasks_go_on().await.expect("let tasks go on");
    }
}

impl ExitGuard for Laptop {
    fn may_leave(&self) -> Leaving<'_> {
        Box::pin(async {
            if self.is_heard.load(Ordering::Acquire) {
                Ok(())
            } else {
                Err(StaysHere("the laptop was not heard".to_owned()))
            }
        })
    }

    fn before_leaving(&self) -> Leaving<'_> {
        self.may_leave()
    }
}

fn task_state(fixture: &Fixture) -> TaskState {
    let reader = fixture.store.reader().expect("reader");
    let task = reader.task(fixture.task.id).expect("task");
    task.expect("the task").state
}

fn assert_waits_for_the_laptop(fixture: &Fixture) {
    assert_eq!(task_state(fixture), TaskState::Waiting);
    let reader = fixture.store.reader().expect("reader");
    let reason = reader
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .rev()
        .find_map(|event| match event.kind {
            TaskEventKind::StateChanged { reason, .. } => reason,
            _ => None,
        });
    let reason = reason.expect("a reason");
    assert!(reason.contains("the laptop was not heard"), "{reason}");
    let shown_by_the_ui = reason.starts_with("its crewmate works in the cloud");
    assert!(shown_by_the_ui, "{reason}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_crewmate_starts_only_after_the_laptop_was_heard() {
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([immediate_turn()]), &cloud.repo_id));
    let laptop = Laptop::unheard(&fixture);
    let supervisor = fixture.supervisor();
    for _ in 0..2 {
        let refused = supervisor.spawn(fixture.spawn_request("open")).await;
        let refused = refused.expect_err("held back").to_string();
        assert!(refused.contains("the laptop was not heard"), "{refused}");
        assert_waits_for_the_laptop(&fixture);
    }
    assert_eq!(new_sessions(&fixture), 0);

    laptop.is_heard_now(&fixture).await;
    assert_eq!(task_state(&fixture), TaskState::Queued);
    let mut events = supervisor.subscribe();
    spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    assert_eq!(task_state(&fixture), TaskState::Running);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_crewmate_is_resumed_and_steered_only_after_the_laptop_was_heard() {
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    let script = cloud_script(&json!([immediate_turn()]), &cloud.repo_id);
    fixture.rewrite_script(&script);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    fixture.rewrite_script(&script);
    let laptop = Laptop::unheard(&fixture);
    supervisor
        .recover_after_restart()
        .await
        .expect("recovery pass");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Dead);
    assert_waits_for_the_laptop(&fixture);
    assert!(supervisor.recover(session.id).await.is_err());
    assert!(supervisor.steer(session.id, "push it").await.is_err());
    assert!(reload_cards(&fixture).is_empty());
    let loads = || {
        let sent = methods(&fixture.log_lines());
        sent.iter()
            .filter(|method| *method == "session/load")
            .count()
    };
    assert_eq!(loads(), 0);
    assert_eq!(received_prompts(&fixture.log_lines()).len(), 1);

    laptop.is_heard_now(&fixture).await;
    assert_eq!(task_state(&fixture), TaskState::Running);
    supervisor.recover(session.id).await.expect("recovered");
    assert_eq!(loads(), 1);
    supervisor
        .steer(session.id, "push it")
        .await
        .expect("steered");
    fixture
        .wait_for_log(|lines| received_prompts(lines).len() == 2)
        .await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cloud_crewmate_can_be_interrupted_and_closed_before_the_laptop_was_heard() {
    let turn = json!({
        "steps":[{"type":"sleepMs","ms":60_000}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = Fixture::new(&json!([])).await;
    let cloud = make_cloud_project(&fixture).await;
    fixture.rewrite_script(&cloud_script(&json!([turn]), &cloud.repo_id));
    let supervisor = fixture.supervisor();
    let request = fixture.spawn_request("open");
    let session = supervisor.spawn(request).await.expect("spawn");
    fixture
        .wait_for_log(|lines| !received_prompts(lines).is_empty())
        .await;
    Laptop::unheard(&fixture);
    supervisor.interrupt(session.id).await.expect("interrupted");
    supervisor.close(session.id).await.expect("closed");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Closed);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_crewmate_works_before_the_laptop_was_heard() {
    let fixture = Fixture::new(&json!([immediate_turn(), immediate_turn()])).await;
    Laptop::unheard(&fixture);
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = spawn_and_wait(&fixture, &supervisor, &mut events, "open").await;
    supervisor
        .steer(session.id, "go on")
        .await
        .expect("steered");
    fixture
        .wait_for_log(|lines| received_prompts(lines).len() == 2)
        .await;
    assert_eq!(task_state(&fixture), TaskState::Running);

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    Laptop::unheard(&fixture);
    supervisor
        .recover_after_restart()
        .await
        .expect("recovery pass");
    assert_eq!(fixture.session_row(session.id).state, SessionState::Active);
    fixture.stop(supervisor).await;
}

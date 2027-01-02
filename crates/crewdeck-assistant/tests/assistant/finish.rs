use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::{Git, TaskWorktree};
use crewdeck_store::{LocalMergeDetails, OpenedPullRequest};
use crewdeck_types::{
    Card, CardId, CardShape, CareLevel, LocalMergeAction, SavedStart, SessionState, Task,
    TaskEvent, TaskEventKind, TaskId, TaskState,
};
use serde_json::{Value, json};

use crate::support::{
    Fixture, WAIT, base_script, git_output, immediate_turn, mcp_results, read_log_lines,
    received_prompts, run_with_three_quarters_of_the_stack,
};

pub(crate) fn create_spawn_turn() -> Value {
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

pub(crate) fn settle_turn() -> Value {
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

pub(crate) fn crew_commit_turn() -> Value {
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

fn crew_commit_with_embedded_repository_turn() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"hello.txt","contents":"hello\n"},
            {"type":"run","program":"git","args":["add","hello.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add hello.txt"
            ]},
            {"type":"run","program":"git","args":["init","-q","dep"]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed hello.txt and created dep"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

struct StartedMerge {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    task: Task,
    card: Card,
    head: String,
    branch: String,
    base_head: String,
}

pub(crate) async fn quick_fixture(assistant_turns: &Value, crew_turns: &Value) -> Fixture {
    let fixture = Fixture::new(assistant_turns, crew_turns).await;
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Quick)
        .await
        .expect("quick care");
    fixture
}

async fn start_merge_card() -> StartedMerge {
    start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await
}

async fn start_merge_card_with(assistant_turns: &Value) -> StartedMerge {
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let fixture = quick_fixture(assistant_turns, &crew_turns).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (task, card) = wait_for_merge_card(&fixture).await;
    let branch = Git::local_branch_name(task.id);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", &branch]);
    let base_head = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    StartedMerge {
        fixture,
        assistant,
        crew,
        task,
        card,
        head,
        branch,
        base_head,
    }
}

pub(crate) async fn wait_for_merge_card(fixture: &Fixture) -> (Task, Card) {
    wait_for_task_merge_card(fixture, "Add hello.txt").await
}

async fn wait_for_task_merge_card(fixture: &Fixture, title: &str) -> (Task, Card) {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(task) = fixture.tasks().iter().find(|task| task.title == title) {
                let cards = cards(fixture, task.id);
                if task.state == TaskState::Waiting
                    && let Some(card) = cards.iter().find(|card| {
                        card.title == format!("Merge \"{}\"?", task.title)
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

pub(crate) async fn wait_until(mut check: impl FnMut() -> bool, what: &str) {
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

pub(crate) async fn answer(fixture: &Fixture, card: &Card, choice: &str) {
    answer_with_note(fixture, card, choice, None).await;
}

pub(crate) async fn answer_with_note(
    fixture: &Fixture,
    card: &Card,
    choice: &str,
    note: Option<&str>,
) {
    fixture
        .store
        .writer()
        .answer_decision(card.id, choice, note.map(str::to_owned))
        .await
        .expect("answer local merge card");
}

pub(crate) fn events(fixture: &Fixture, task_id: TaskId) -> Vec<TaskEvent> {
    fixture.read(|reader| reader.events(task_id))
}

pub(crate) fn cards(fixture: &Fixture, task_id: TaskId) -> Vec<Card> {
    fixture.read(|reader| reader.cards(task_id))
}

pub(crate) fn task(fixture: &Fixture, task_id: TaskId) -> Task {
    fixture.read(|reader| reader.task(task_id)).expect("task")
}

pub(crate) fn run_git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(crate) fn ref_exists(repo: &Path, reference: &str) -> bool {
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

async fn wait_for_refusal_prompt(fixture: &Fixture, task_id: TaskId) -> String {
    let marker = format!("({task_id})");
    let lines = fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck could not do it") && prompt.contains(&marker)
            })
        })
        .await;
    let marker = format!("({task_id})");
    received_prompts(&lines)
        .into_iter()
        .find(|prompt| prompt.contains("crewdeck could not do it") && prompt.contains(&marker))
        .expect("refusal prompt")
}

pub(crate) fn kept_ref(task_id: TaskId) -> String {
    format!("refs/crewdeck/kept/{task_id}")
}

async fn stop_started(started: StartedMerge) {
    let StartedMerge {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

async fn make_cloud_project(fixture: &Fixture) -> PathBuf {
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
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
    let origin = dir.join("origin.git");
    run_git(
        &repo,
        &[
            "config",
            &format!("url.{}.insteadOf", origin.display()),
            "https://github.com/owner/repo.git",
        ],
    );
    run_git(&repo, &["push", "-q", "origin", "main"]);
    fixture
        .store
        .writer()
        .set_project_worker_location(fixture.project.id, crewdeck_types::WorkerLocation::Cloud)
        .await
        .expect("cloud location");
    origin
}

pub(crate) fn cloud_work_turn(fixture: &Fixture) -> Value {
    let dir = fixture.dir.path();
    let vm = dir.join("vm");
    let shell = format!(
        "#!/bin/sh\nset -e\ncd \"$1\"\nbranch=crewdeck/task/$(basename \"$PWD\")\ngit clone -q '{}' '{}'\ncd '{}'\ngit config user.email cloud@example.test\ngit config user.name cloud\ngit checkout -q -b \"$branch\" origin/main\nprintf 'cloud work\\n' > cloud.txt\ngit add cloud.txt\ngit commit -q -m \"cloud work\"\ngit push -q origin \"$branch\"\n",
        dir.join("origin.git").display(),
        vm.display(),
        vm.display()
    );
    std::fs::write(dir.join("vm-work.sh"), shell).expect("vm script");
    json!({
        "steps":[
            {"type":"run","program":"sh","args":[dir.join("vm-work.sh").to_string_lossy(), "."]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"cloud work done"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

pub(crate) fn cloud_options() -> Value {
    json!([
        {"id":"repos","name":"Repositories","type":"select","currentValue":"","options":[{"value":"owner/repo","name":"owner/repo"}]},
        {"id":"devin_version","name":"Devin version","type":"select","currentValue":"devin-2-5","options":[{"value":"devin-2-5","name":"devin-2-5"}]}
    ])
}

#[tokio::test]
async fn cloud_synced_work_lands_by_local_fast_forward() {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([immediate_turn(), immediate_turn(), immediate_turn()]),
    )
    .await;
    let repo = fixture.dir.path().join("repo");
    let origin = make_cloud_project(&fixture).await;
    let crew_turns = json!([
        cloud_work_turn(&fixture),
        immediate_turn(),
        immediate_turn()
    ]);
    let mut crew_script = base_script("crew-session", &crew_turns);
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);

    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (cloud_task, card) = wait_for_merge_card(&fixture).await;
    let branch = format!("crewdeck/task/{}", cloud_task.id);
    let local = Git::local_branch_name(cloud_task.id);
    let head = git_output(&repo, &["rev-parse", &local]);
    let base_head = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    assert_ne!(head, base_head, "the cloud worker pushed a commit");
    let origin_head = git_output(&origin, &["rev-parse", &branch]);
    assert_eq!(head, origin_head, "the local task branch matches origin");

    answer(&fixture, &card, "land").await;
    wait_until(
        || {
            task(&fixture, cloud_task.id).state == TaskState::Done
                && events(&fixture, cloud_task.id)
                    .iter()
                    .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
        },
        "the cloud work to land",
    )
    .await;
    assert_eq!(git_output(&repo, &["rev-parse", "refs/heads/main"]), head);
    assert_eq!(
        git_output(
            &repo,
            &["show", "--format=", "--name-only", "refs/heads/main"]
        )
        .lines()
        .next()
        .expect("landed file"),
        "cloud.txt"
    );
    fixture.stop(assistant, crew).await;
}

struct UnfetchedWork {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    repo: PathBuf,
    origin: PathBuf,
}

async fn start_cloud_work_that_could_not_be_fetched() -> UnfetchedWork {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            immediate_turn(),
            settle_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([]),
    )
    .await;
    let repo = fixture.dir.path().join("repo");
    let origin = make_cloud_project(&fixture).await;
    let missing = fixture.dir.path().join("missing.git");
    let mut work = cloud_work_turn(&fixture);
    work["steps"].as_array_mut().expect("steps").push(json!({
        "type":"run","program":"git",
        "args":["remote","set-url","origin",missing.to_string_lossy()]
    }));
    let mut crew_script = base_script("crew-session", &json!([work]));
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("could not fetch the task branch"))
        })
        .await;
    UnfetchedWork {
        fixture,
        assistant,
        crew,
        repo,
        origin,
    }
}

fn restore_origin(repo: &Path) {
    run_git(
        repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/owner/repo.git",
        ],
    );
}

async fn settle_is_refused_and_the_task_stays_open(work: &UnfetchedWork) -> String {
    let fixture = &work.fixture;
    let open = fixture.tasks().remove(0);
    let branch = Git::local_branch_name(open.id);
    let before = git_output(&work.repo, &["rev-parse", &branch]);
    fixture.post_user("finish it").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let settled = &mcp_results(&lines, "settle_task")[0]["result"];
    assert_eq!(settled["isError"], true, "{settled}");
    assert_eq!(task(fixture, open.id).state, open.state);
    assert_ne!(open.state, TaskState::Done);
    assert!(cards(fixture, open.id).is_empty());
    let session = fixture
        .store
        .reader()
        .expect("reader")
        .sessions(open.id)
        .expect("sessions")
        .remove(0);
    assert_eq!(session.state, SessionState::Active);
    let worktree = PathBuf::from(session.worktree_path.expect("worktree"));
    assert_eq!(git_output(&worktree, &["rev-parse", "HEAD"]), before);
    settled.to_string()
}

#[tokio::test]
async fn settling_fetches_cloud_work_that_had_not_come_back() {
    let work = start_cloud_work_that_could_not_be_fetched().await;
    restore_origin(&work.repo);
    work.fixture.post_user("finish it").await;
    let (cloud_task, card) = wait_for_merge_card(&work.fixture).await;
    let branch = format!("crewdeck/task/{}", cloud_task.id);
    let pushed = git_output(&work.origin, &["rev-parse", &branch]);
    let local = Git::local_branch_name(cloud_task.id);
    assert_eq!(git_output(&work.repo, &["rev-parse", &local]), pushed);
    answer(&work.fixture, &card, "land").await;
    wait_until(
        || task(&work.fixture, cloud_task.id).state == TaskState::Done,
        "the fetched cloud work to land",
    )
    .await;
    assert_eq!(
        git_output(&work.repo, &["rev-parse", "refs/heads/main"]),
        pushed
    );
    work.fixture.stop(work.assistant, work.crew).await;
}

#[tokio::test]
async fn settling_stops_while_the_cloud_work_cannot_be_fetched() {
    let work = start_cloud_work_that_could_not_be_fetched().await;
    let reason = settle_is_refused_and_the_task_stays_open(&work).await;
    assert!(reason.contains("stays open"), "{reason}");
    assert!(reason.contains("missing.git"), "{reason}");
    work.fixture.stop(work.assistant, work.crew).await;
}

#[tokio::test]
async fn settling_stops_when_the_cloud_branch_was_rewritten_unasked() {
    let work = start_cloud_work_that_could_not_be_fetched().await;
    restore_origin(&work.repo);
    let open = work.fixture.tasks().remove(0);
    let session = work
        .fixture
        .store
        .reader()
        .expect("reader")
        .sessions(open.id)
        .expect("sessions")
        .remove(0);
    let worktree = PathBuf::from(session.worktree_path.expect("worktree"));
    run_git(
        &worktree,
        &[
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "work that origin lost",
        ],
    );
    let reason = settle_is_refused_and_the_task_stays_open(&work).await;
    assert!(reason.contains("did not ask for"), "{reason}");
    work.fixture.stop(work.assistant, work.crew).await;
}

#[tokio::test]
async fn a_cloud_task_lands_after_another_task_landed_first() {
    let settle_and_steer = json!({
        "steps":[
            settle_turn()["steps"][0],
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "text":"rebase as asked"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            settle_and_steer,
            settle_turn(),
            immediate_turn()
        ]),
        &json!([]),
    )
    .await;
    let dir = fixture.dir.path();
    let repo = dir.join("repo");
    make_cloud_project(&fixture).await;
    let rebase = format!(
        "#!/bin/sh\nset -e\ncd '{}'\ngit fetch -q origin\ngit rebase -q origin/crewdeck/task/first\ngit push -q --force-with-lease origin HEAD\n",
        dir.join("vm").display()
    );
    std::fs::write(dir.join("vm-rebase.sh"), rebase).expect("rebase script");
    let rebase_turn = json!({
        "steps":[{"type":"run","program":"sh","args":[dir.join("vm-rebase.sh").to_string_lossy()]}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let mut crew_script = base_script(
        "crew-session",
        &json!([cloud_work_turn(&fixture), rebase_turn]),
    );
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);

    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (second, card) = wait_for_merge_card(&fixture).await;
    let branch = Git::local_branch_name(second.id);
    let before = git_output(&repo, &["rev-parse", &branch]);

    std::fs::write(repo.join("first.txt"), "first\n").expect("first task work");
    run_git(&repo, &["add", "first.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "first task"]);
    run_git(
        &repo,
        &[
            "push",
            "-q",
            "origin",
            "HEAD:refs/heads/crewdeck/task/first",
        ],
    );
    let moved = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    answer(&fixture, &card, "land").await;

    let merge_cards = || {
        events(&fixture, second.id)
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::LocalMergeCardPosted { card_id, head, .. } => Some((card_id, head)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    wait_until(|| merge_cards().len() == 3, "the card for the rebased head").await;
    let settles = mcp_results(
        &fixture.wait_for_assistant_log(|_| true).await,
        "settle_task",
    );
    let steps = settles[1]["result"]["structuredContent"]["rebaseNeeded"]
        .as_str()
        .expect("rebase steps");
    assert!(steps.contains(&moved), "{steps}");
    assert!(steps.contains("--force-with-lease"), "{steps}");
    assert!(!steps.contains("post_card"), "{steps}");

    let (card_id, rebased) = merge_cards().remove(2);
    assert_ne!(rebased, before);
    assert_eq!(
        git_output(&repo, &["rev-parse", &Git::kept_ref(second.id)]),
        before
    );
    fixture
        .store
        .writer()
        .answer_decision(card_id, "land", None)
        .await
        .expect("land the rebased work");
    wait_until(
        || task(&fixture, second.id).state == TaskState::Done,
        "the rebased cloud work to land",
    )
    .await;
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        rebased
    );
    assert!(repo.join("first.txt").exists());
    assert!(repo.join("cloud.txt").exists());
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_cloud_task_without_an_open_worker_still_gets_the_cloud_rebase_steps() {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            settle_turn(),
            immediate_turn()
        ]),
        &json!([]),
    )
    .await;
    make_cloud_project(&fixture).await;
    let mut crew_script = base_script("crew-session", &json!([cloud_work_turn(&fixture)]));
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (cloud_task, card) = wait_for_merge_card(&fixture).await;
    crew.close(fixture.sessions(cloud_task.id)[0].id)
        .await
        .expect("close the cloud worker");

    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("first.txt"), "first\n").expect("first task work");
    run_git(&repo, &["add", "first.txt"]);
    run_git(&repo, &["commit", "-q", "-m", "first task"]);
    let moved = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    answer(&fixture, &card, "land").await;

    let refusal = wait_for_refusal_prompt(&fixture, cloud_task.id).await;
    assert!(refusal.contains("rebaseNeeded"), "{refusal}");
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let settles = mcp_results(&lines, "settle_task");
    let steps = settles[1]["result"]["structuredContent"]["rebaseNeeded"]
        .as_str()
        .expect("rebase steps");
    assert!(steps.contains(&moved), "{steps}");
    assert!(steps.contains("push main to origin"), "{steps}");
    assert!(steps.contains("spawn_crewmate"), "{steps}");
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_cloud_worker_is_not_offered_the_tools_and_worktree_it_does_not_have() {
    let fixture = quick_fixture(&json!([create_spawn_turn(), immediate_turn()]), &json!([])).await;
    make_cloud_project(&fixture).await;
    let mut crew_script = base_script("crew-session", &json!([immediate_turn()]));
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let lines = fixture
        .wait_for_crew_log(|lines| !received_prompts(lines).is_empty())
        .await;
    let prompt = received_prompts(&lines).remove(0);
    assert!(
        prompt.contains("create hello.txt and commit it"),
        "{prompt}"
    );
    for missing in ["report_status", "post_card", "worktree"] {
        assert!(!prompt.contains(missing), "{missing}: {prompt}");
    }
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_cloud_builder_with_an_unknown_model_is_reviewed_and_the_card_says_so() {
    let fixture = Fixture::new(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            settle_turn(),
            immediate_turn()
        ]),
        &json!([]),
    )
    .await;
    make_cloud_project(&fixture).await;
    let mut crew_script = base_script("crew-session-{unique}", &json!([cloud_work_turn(&fixture)]));
    crew_script["initialize"]["authStatus"] = json!(true);
    crew_script["authStatus"] = json!({"state":"authenticated"});
    crew_script["cloudConfigOptions"] = cloud_options();
    crew_script["configOptions"] = json!([
        {"id":"model","name":"Model","type":"select","currentValue":"opus","options":[{"value":"opus","name":"opus"}]}
    ]);
    crew_script["modelTurns"] = json!({"opus":[{
        "steps":[{"type":"mcpCall","tool":"report_status","arguments":{
            "reason":"the change is sound",
            "review":{"verdict":"looksGood","findings":[]}
        }}],
        "response":{"stopReason":"end_turn","usage":null}
    }]});
    fixture.replace_crew_script(&crew_script);

    let (assistant, crew) = fixture.start_with_nested_crew_state().await;
    fixture.post_user("add hello.txt").await;
    let (_, card) = wait_for_merge_card(&fixture).await;
    assert!(
        card.body_html
            .contains("builder model unknown (cloud), different model not proven"),
        "{}",
        card.body_html
    );
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn an_answered_cloud_reload_card_is_carried_out_before_the_assistant_hears_of_it() {
    let fixture = quick_fixture(
        &json!([create_spawn_turn(), immediate_turn(), immediate_turn()]),
        &json!([]),
    )
    .await;
    make_cloud_project(&fixture).await;
    let mut crew_script = base_script("crew-session", &json!([immediate_turn()]));
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    fixture.wait_for_crew_reports(1).await;
    fixture.wait_for_assistant_empty().await;
    let task_id = fixture.tasks().remove(0).id;
    let session = fixture.sessions(task_id).remove(0);
    let card = fixture
        .store
        .writer()
        .post_cloud_reload_card(
            session.id,
            "The cloud worker could not be reached",
            "",
            vec![crewdeck_types::DecisionOption {
                id: "stop".to_owned(),
                label: "Stop".to_owned(),
                recommended: false,
            }],
        )
        .await
        .expect("post card")
        .expect("no other card is open");
    answer(&fixture, &card, "stop").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("crewdeck closed the cloud session"))
        })
        .await;
    assert!(!lines.is_empty());
    assert_eq!(
        fixture.sessions(task_id).remove(0).state,
        SessionState::Closed
    );
    fixture.stop(assistant, crew).await;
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
    assert_eq!(option_ids, vec!["land", "discard"]);
    assert_eq!(options[0].label, "Land");
    assert_eq!(options[1].label, "Discard");
    assert!(options[0].recommended);
    let body = &started.card.body_html;
    assert!(!body.contains("Review:"), "{body}");
    assert!(body.contains("The crewmate finished this work"), "{body}");
    assert!(
        body.contains("What changed: 1 commit touching 1 file"),
        "{body}"
    );
    assert!(body.contains("Add hello.txt"), "{body}");
    assert!(
        body.contains(&format!(
            "branch <code>{}</code>",
            Git::branch_name(started.task.id)
        )),
        "{body}"
    );
    assert!(body.contains("+1 -0"), "{body}");
    assert!(
        body.contains(&format!("head <code>{}</code>", &started.head[..12])),
        "{body}"
    );
    let positions = [
        "What changed: 1 commit",
        "Add hello.txt",
        "branch <code>",
        "The crewmate finished this work",
    ]
    .map(|part| body.find(part).expect(part));
    assert!(positions.is_sorted(), "{body}");
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let settled = &mcp_results(&lines, "settle_task")[0]["result"];
    assert_ne!(settled["isError"], true, "{settled}");
    assert_eq!(
        settled["structuredContent"]["waitingFor"],
        json!("localMerge"),
        "{settled}"
    );
    assert_eq!(
        settled["structuredContent"]["posted"],
        json!(true),
        "{settled}"
    );
    assert!(
        events(fixture, started.task.id)
            .iter()
            .any(|event| matches!(
                &event.kind,
                TaskEventKind::LocalMergeCardPosted {
                    card_id,
                    base_head: Some(base_head),
                    ..
                } if *card_id == started.card.id && base_head.as_str() == started.base_head.as_str()
            )),
        "{:?}",
        events(fixture, started.task.id)
    );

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
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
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
            &Git::branch_name(started.task.id),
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
        receipt
            .body_html
            .contains("now in the target branch on this machine"),
        "{}",
        receipt.body_html
    );
    assert!(
        !receipt.body_html.contains("fast-forwarded"),
        "{}",
        receipt.body_html
    );
    assert!(
        receipt.body_html.contains(&kept_ref(started.task.id)),
        "{}",
        receipt.body_html
    );

    stop_started(started).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_death_after_posting_the_merge_card_redelivers_the_waiting_action() {
    let settle_then_die = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"hello.txt was committed"
            }},
            {"type":"exit","once":true}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_then_die,
            immediate_turn(),
            immediate_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([crew_commit_turn(), immediate_turn(), immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 3)
        .await;
    fixture.wait_for_assistant_empty().await;
    let prompts = received_prompts(&lines);
    assert!(
        prompts[2].contains("posted the local merge card"),
        "{}",
        prompts[2]
    );
    assert!(
        prompts[2].contains("waiting for the user's answer and is not settled yet"),
        "{}",
        prompts[2]
    );
    let merge_task = fixture
        .tasks()
        .into_iter()
        .find(|task| task.title == "Add hello.txt")
        .expect("hello task");
    assert_eq!(merge_task.state, TaskState::Waiting);
    assert_eq!(
        events(&fixture, merge_task.id)
            .iter()
            .filter(|event| matches!(event.kind, TaskEventKind::LocalMergeCardPosted { .. }))
            .count(),
        1
    );

    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn land_receipt_does_not_claim_a_fast_forward_when_the_target_already_had_the_work() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    git_output(&repo, &["merge", "--ff-only", &started.head]);

    answer(fixture, &started.card, "land").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the already landed task to settle",
    )
    .await;

    let receipt = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Merged: {}", started.task.title))
        .expect("merged receipt");
    assert!(
        receipt
            .body_html
            .contains("now in the target branch on this machine"),
        "{}",
        receipt.body_html
    );
    assert!(
        !receipt.body_html.contains("fast-forwarded"),
        "{}",
        receipt.body_html
    );

    stop_started(started).await;
}

#[tokio::test]
async fn a_rewritten_target_after_the_merge_is_not_an_unchanged_refusal() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-merge");
    std::fs::write(
        &hook,
        "#!/bin/sh\nbase=$(git rev-parse ORIG_HEAD)\nhead=$(git rev-parse HEAD)\ngit update-ref \"$(git symbolic-ref HEAD)\" \"$base\" \"$head\"\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    answer(fixture, &started.card, "land").await;
    let marker = format!("({})", started.task.id);
    let lines = fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck could not finish it") && prompt.contains(&marker)
            })
        })
        .await;
    let prompt = received_prompts(&lines)
        .into_iter()
        .find(|prompt| prompt.contains("crewdeck could not finish it"))
        .expect("post-merge verification failure prompt");

    assert!(prompt.contains("Chosen option: Land (land)"), "{prompt}");
    assert!(
        prompt.contains("does not contain the reviewed commit"),
        "{prompt}"
    );
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }) }),
        "{:?}",
        events(fixture, started.task.id)
    );
    assert!(
        cards(fixture, started.task.id)
            .iter()
            .all(|card| !card.title.starts_with("Could not merge ")),
        "{:?}",
        cards(fixture, started.task.id)
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));

    stop_started(started).await;
}

#[tokio::test]
async fn a_landed_task_keeps_its_ref_and_the_assistant_can_finish_after_cleanup_fails() {
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        {
            "steps":[
                {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                    "taskId":"{{created.task.id}}",
                    "prompt":"remove the leftover stray.txt from your worktree"
                }}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        },
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let stray = worktree.join("stray.txt");
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-merge");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\necho stray > '{}'\n",
            stray.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fixture.replace_crew_script(&base_script(
        "crew-session-cleanup",
        &json!([
            {
                "steps":[
                    {"type":"run","program":"git","args":["clean","-f","--","stray.txt"]},
                    {"type":"update","update":{
                        "sessionUpdate":"agent_message_chunk",
                        "content":{"type":"text","text":"removed stray.txt"}
                    }}
                ],
                "response":{"stopReason":"end_turn","usage":null}
            },
            immediate_turn(),
            immediate_turn()
        ]),
    ));

    answer(fixture, &started.card, "land").await;
    let marker = format!("({})", started.task.id);
    let lines = fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck could not finish it") && prompt.contains(&marker)
            })
        })
        .await;
    let prompt = received_prompts(&lines)
        .into_iter()
        .find(|prompt| prompt.contains("crewdeck could not finish it"))
        .expect("failure prompt");
    assert!(prompt.contains("Chosen option: Land (land)"), "{prompt}");
    assert!(prompt.contains("uncommitted changes"), "{prompt}");
    assert!(
        events(fixture, started.task.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the assistant to finish the landed task",
    )
    .await;
    let lines = read_log_lines(&fixture.assistant_log);
    let spawned = mcp_results(&lines, "spawn_crewmate");
    assert_ne!(
        spawned.last().expect("cleanup spawn")["result"]["isError"],
        true
    );
    assert!(
        cards(fixture, started.task.id)
            .iter()
            .all(|card| card.title != crewdeck_assistant::UNHANDLED_CARD_TITLE),
        "{:?}",
        cards(fixture, started.task.id)
    );
    assert!(!stray.exists());
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

async fn start_settle_race() -> StartedMerge {
    start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        {
            "steps":[
                {"type":"sleepMs","ms":1000},
                {"type":"mcpCall","tool":"settle_task","arguments":{
                    "taskId":"{{created.task.id}}",
                    "outcome":"done",
                    "reason":"hello.txt was committed"
                }}
            ],
            "response":{"stopReason":"end_turn","usage":null}
        },
        immediate_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await
}

async fn answer_while_the_assistant_settles(started: &StartedMerge, choice: &str) -> Value {
    let fixture = &started.fixture;
    fixture.post_user("finish the hello task").await;
    fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 3)
        .await;
    answer(fixture, &started.card, choice).await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    mcp_results(&lines, "settle_task")[1]["result"].clone()
}

#[tokio::test]
async fn settling_while_a_land_answer_waits_carries_out_the_answer() {
    let started = start_settle_race().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);

    let settled = &answer_while_the_assistant_settles(&started, "land").await;
    assert_ne!(settled["isError"], true, "{settled}");
    assert_eq!(
        settled["structuredContent"]["finishedByLocalMerge"], true,
        "{settled}"
    );
    assert_eq!(
        settled["structuredContent"]["task"]["state"], "done",
        "{settled}"
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Done);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
    assert!(!worktree.exists());
    fixture.wait_for_assistant_empty().await;
    let merged = events(fixture, started.task.id)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
        .count();
    assert_eq!(merged, 1);

    stop_started(started).await;
}

#[tokio::test]
async fn settling_a_task_with_an_embedded_repository_refuses_manual_finish() {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([
            crew_commit_with_embedded_repository_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let settled = &mcp_results(&lines, "settle_task")[0]["result"];

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(text.contains("embedded git repository"), "{text}");
    assert!(text.contains("finish it with git by hand"), "{text}");
    assert!(
        !text.contains("ask the crewmate to commit or remove them"),
        "{text}"
    );
    let created = fixture
        .tasks()
        .into_iter()
        .find(|task| task.title == "Add hello.txt")
        .expect("hello task");
    assert_eq!(created.state, TaskState::Running);
    let session = fixture.sessions(created.id)[0].clone();
    let worktree = PathBuf::from(session.worktree_path.expect("worktree path"));
    assert!(worktree.join("dep").join(".git").is_dir());

    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn settling_a_dirty_task_while_a_discard_answer_waits_keeps_the_uncommitted_work() {
    let started = start_settle_race().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(worktree.join("scratch.txt"), "not committed\n").unwrap();

    let settled = &answer_while_the_assistant_settles(&started, "discard").await;

    assert_ne!(settled["isError"], true, "{settled}");
    assert_eq!(
        settled["structuredContent"]["finishedByLocalMerge"], true,
        "{settled}"
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Done);
    let kept = kept_ref(started.task.id);
    assert_eq!(
        git_output(&repo, &["rev-parse", &format!("{kept}^")]),
        started.head
    );
    assert_eq!(
        git_output(&repo, &["show", &format!("{kept}:scratch.txt")]),
        "not committed"
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(!worktree.exists());
    fixture.wait_for_assistant_empty().await;
    let discarded = events(fixture, started.task.id)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::LocalDiscarded { .. }))
        .count();
    assert_eq!(discarded, 1);

    stop_started(started).await;
}

#[tokio::test]
async fn settling_a_dirty_task_while_a_land_answer_waits_refuses_the_land_clearly() {
    let started = start_settle_race().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(worktree.join("scratch.txt"), "not committed\n").unwrap();

    let settled = &answer_while_the_assistant_settles(&started, "land").await;

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(text.contains("could not do it"), "{text}");
    assert!(text.contains("uncommitted changes"), "{text}");
    assert!(text.contains("scratch.txt"), "{text}");
    let refusals = events(fixture, started.task.id)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
        .count();
    assert_eq!(refusals, 1);
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("scratch.txt")).unwrap(),
        "not committed\n"
    );
    assert!(!ref_exists(&repo, &kept_ref(started.task.id)));

    stop_started(started).await;
}

async fn a_filter_refuses_the_answer(choice: &str) {
    let started = start_settle_race().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let ran = fixture.dir.path().join("ran.log");
    let program = format!("touch '{}'; cat", ran.display());
    git_output(&repo, &["config", "filter.f.clean", &program]);
    std::fs::write(worktree.join(".gitattributes"), "README.md filter=f\n").expect("rule");
    std::fs::write(worktree.join("README.md"), "edit\n").expect("edit");

    let settled = &answer_while_the_assistant_settles(&started, choice).await;

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(
        text.contains("this project uses a Git filter crewdeck will not run"),
        "{text}"
    );
    assert!(text.contains("finish this task by hand"), "{text}");
    assert!(!ran.exists());
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("README.md")).expect("kept edit"),
        "edit\n"
    );
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Active
    );
    assert!(!ref_exists(&repo, &kept_ref(started.task.id)));

    stop_started(started).await;
}

#[tokio::test]
async fn landing_a_task_that_uses_a_git_filter_is_refused_with_a_plain_message() {
    a_filter_refuses_the_answer("land").await;
}

#[tokio::test]
async fn discarding_a_task_that_uses_a_git_filter_is_refused_with_a_plain_message() {
    a_filter_refuses_the_answer("discard").await;
}

#[tokio::test]
async fn settling_a_task_that_uses_a_git_filter_offers_no_card_until_it_is_finished_by_hand() {
    let settle_later = json!({
        "steps":[{"type":"mcpCall","tool":"settle_task","arguments":{
            "taskId":"{{created.task.id}}",
            "outcome":"done",
            "reason":"hello.txt was committed"
        }}],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            immediate_turn(),
            settle_later.clone(),
            settle_later,
            immediate_turn()
        ]),
        &json!([crew_commit_turn(), immediate_turn(), immediate_turn()]),
    )
    .await;
    let repo = fixture.dir.path().join("repo");
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    git_output(&repo, &["config", "filter.f.clean", "cat"]);
    let created = fixture
        .tasks()
        .into_iter()
        .find(|task| task.title == "Add hello.txt")
        .expect("hello task");
    let session = fixture.sessions(created.id)[0].clone();
    let worktree = PathBuf::from(session.worktree_path.expect("worktree path"));
    std::fs::write(repo.join(".git/info/attributes"), "*.md filter=f\n").unwrap();

    fixture.post_user("finish the hello task").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let settled = &mcp_results(&lines, "settle_task")[0]["result"];

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(text.contains("finish this task by hand"), "{text}");
    assert!(cards(&fixture, created.id).is_empty());
    assert!(worktree.is_dir());

    let branch = Git::local_branch_name(created.id);
    git_output(&repo, &["merge", "--ff-only", &branch]);
    let folder = worktree.to_string_lossy().into_owned();
    git_output(&repo, &["worktree", "remove", "--force", &folder]);
    git_output(&repo, &["branch", "-D", &branch]);
    fixture.post_user("it is merged now").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let settled = &mcp_results(&lines, "settle_task")[1]["result"];
    assert_ne!(settled["isError"], true, "{settled}");
    assert_eq!(task(&fixture, created.id).state, TaskState::Done);

    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_locked_target_checkout_during_land_is_retried_without_a_false_refusal() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"sleepMs","ms":3000},
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"finish the answered land"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let lock = repo.join(".git").join("index.lock");
    std::fs::write(&lock, "").unwrap();

    answer(fixture, &started.card, "land").await;
    let marker = format!("({})", started.task.id);
    fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck could not finish it") && prompt.contains(&marker)
            })
        })
        .await;
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }) })
    );
    assert!(
        cards(fixture, started.task.id)
            .iter()
            .all(|card| { card.title != format!("Could not merge {}", started.task.title) })
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    std::fs::remove_file(&lock).unwrap();

    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the retried land to finish",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert!(!worktree.exists());
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }) })
    );
    assert!(
        events(fixture, started.task.id)
            .iter()
            .any(|event| { matches!(event.kind, TaskEventKind::LocalMerged { .. }) })
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_as_unsupported_when_an_embedded_repository_appears_after_the_card() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let worktree = session_worktree(&started);
    git_output(&worktree, &["init", "-q", "dep"]);

    answer(fixture, &started.card, "land").await;
    wait_until(
        || {
            events(fixture, started.task.id)
                .iter()
                .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
        },
        "the embedded-repository refusal",
    )
    .await;

    let refusal = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused { reason, action, .. } => Some((reason, action)),
            _ => None,
        })
        .expect("refusal event");
    assert!(
        refusal.0.contains("embedded git repository"),
        "{}",
        refusal.0
    );
    assert!(
        refusal.0.contains("finish it with git by hand"),
        "{}",
        refusal.0
    );
    assert!(!refusal.0.contains("uncommitted changes"), "{}", refusal.0);
    assert_eq!(refusal.1, LocalMergeAction::Land);
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert!(worktree.join("dep").join(".git").is_dir());
    assert!(ref_exists(
        &fixture.dir.path().join("repo"),
        &format!("refs/heads/{}", started.branch)
    ));

    stop_started(started).await;
}

#[tokio::test]
async fn a_redelivered_land_answer_after_the_merge_was_recorded_still_cleans_up() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    git_output(&repo, &["merge", "--ff-only", &started.head]);
    fixture
        .store
        .writer()
        .record_local_merged(
            started.task.id,
            started.card.id,
            LocalMergeDetails {
                branch: Git::branch_name(started.task.id),
                base: "main".to_owned(),
                head: started.head.clone(),
            },
        )
        .await
        .expect("record the earlier merge");

    answer(fixture, &started.card, "land").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the redelivered land to settle",
    )
    .await;

    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Closed
    );
    let merged = events(fixture, started.task.id)
        .iter()
        .filter(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
        .count();
    assert_eq!(merged, 1);

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_when_default_care_arrives_after_an_unreviewed_card() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");

    answer(fixture, &started.card, "land").await;
    wait_until(
        || {
            events(fixture, started.task.id)
                .iter()
                .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
        },
        "the missing-review refusal",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert!(!repo.join("hello.txt").exists());
    assert!(worktree.is_dir());
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert_eq!(
        fixture.sessions(started.task.id)[0].state,
        SessionState::Active
    );
    let refusal = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused { reason, action, .. } => Some((reason, action)),
            _ => None,
        })
        .expect("refusal event");
    assert!(
        refusal.0.contains("has no matching review")
            && refusal.0.contains("a new review is needed")
            && refusal.0.contains("settle_task with outcome done"),
        "{}",
        refusal.0
    );
    assert_eq!(refusal.1, LocalMergeAction::Land);
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_when_the_target_checkout_is_dirty() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(repo.join("README.md"), "do not touch\n").unwrap();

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
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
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
            TaskEventKind::LocalMergeRefused { reason, action, .. } => Some((reason, action)),
            _ => None,
        })
        .expect("refusal event");
    assert!(refusal.0.contains("uncommitted changes"), "{}", refusal.0);
    assert_eq!(refusal.1, LocalMergeAction::Land);
    let note = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Could not merge {}", started.task.title))
        .expect("refusal note");
    assert!(
        note.body_html.contains("uncommitted changes"),
        "{}",
        note.body_html
    );
    let prompt = wait_for_refusal_prompt(fixture, started.task.id).await;
    assert!(prompt.contains("Chosen option: Land (land)"), "{prompt}");
    assert!(
        prompt.contains(&format!("Reason: {}", refusal.0)),
        "{prompt}"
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
    assert!(
        refusal.contains("the target branch moved after this card was posted"),
        "{refusal}"
    );
    let prompt = wait_for_refusal_prompt(fixture, started.task.id).await;
    assert!(prompt.contains(&format!("Reason: {refusal}")), "{prompt}");
    assert!(prompt.contains("rebase"), "{prompt}");

    stop_started(started).await;
}

#[tokio::test]
async fn land_is_refused_when_the_target_is_rewound_after_the_card() {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            immediate_turn()
        ]),
        &json!([crew_commit_turn(), immediate_turn(), immediate_turn()]),
    )
    .await;
    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("base.txt"), "reviewed base\n").unwrap();
    git_output(&repo, &["add", "base.txt"]);
    git_output(&repo, &["commit", "-m", "reviewed base"]);
    let pinned_base = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    let rewound_base = git_output(&repo, &["rev-parse", "refs/heads/main^"]);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (merge_task, card) = wait_for_merge_card(&fixture).await;
    let branch = Git::local_branch_name(merge_task.id);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        pinned_base
    );
    git_output(&repo, &["reset", "-q", "--hard", &rewound_base]);

    answer(&fixture, &card, "land").await;
    wait_until(
        || {
            events(&fixture, merge_task.id)
                .iter()
                .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
        },
        "the rewound-target refusal",
    )
    .await;

    let refusal = events(&fixture, merge_task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused { reason, action, .. } => Some((reason, action)),
            _ => None,
        })
        .expect("refusal event");
    assert!(
        refusal
            .0
            .contains("the target branch moved after this card was posted"),
        "{}",
        refusal.0
    );
    assert_eq!(refusal.1, LocalMergeAction::Land);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        rewound_base
    );
    assert!(!repo.join("hello.txt").exists());
    assert!(ref_exists(&repo, &format!("refs/heads/{branch}")));
    assert_eq!(task(&fixture, merge_task.id).state, TaskState::Waiting);
    assert!(
        events(&fixture, merge_task.id)
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );

    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn settling_after_a_rebase_replaces_the_open_local_merge_card() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the rebased work is ready"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(repo.join("base.txt"), "base moved\n").unwrap();
    git_output(&repo, &["add", "base.txt"]);
    git_output(&repo, &["commit", "-m", "base moves"]);
    git_output(&worktree, &["rebase", "main"]);
    let rebased_head = git_output(&repo, &["rev-parse", &started.branch]);
    assert_ne!(rebased_head, started.head);

    fixture.post_user("the task was rebased").await;
    wait_until(
        || {
            events(fixture, started.task.id).iter().any(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::LocalMergeCardPosted { head, .. } if *head == rebased_head
                )
            })
        },
        "the rebased merge card",
    )
    .await;

    let task_events = events(fixture, started.task.id);
    let merge_cards = task_events
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::LocalMergeCardPosted { card_id, head, .. } => Some((*card_id, head)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(merge_cards.len(), 2, "{merge_cards:?}");
    assert_eq!(merge_cards[0].1, &started.head);
    assert_eq!(merge_cards[1].1, &rebased_head);
    let all_cards = cards(fixture, started.task.id);
    let old = all_cards
        .iter()
        .find(|card| card.id == started.card.id)
        .expect("original merge card");
    assert!(
        matches!(
            &old.shape,
            CardShape::Decision {
                expired_at_ms: Some(_),
                answer: None,
                ..
            }
        ),
        "{old:?}"
    );
    let fresh = all_cards
        .iter()
        .find(|card| card.id == merge_cards[1].0)
        .expect("rebased merge card");
    assert!(
        matches!(
            &fresh.shape,
            CardShape::Decision {
                expired_at_ms: None,
                answer: None,
                ..
            }
        ),
        "{fresh:?}"
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);

    stop_started(started).await;
}

#[tokio::test]
async fn settling_after_the_target_moves_offers_discard_until_the_branch_is_rebased() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"review the moved target"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let rebased_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the rebased work is ready"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        rebased_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(repo.join("base.txt"), "target moved\n").unwrap();
    git_output(&repo, &["add", "base.txt"]);
    git_output(&repo, &["commit", "-m", "move target"]);
    let moved_base = git_output(&repo, &["rev-parse", "refs/heads/main"]);

    fixture.post_user("the target branch moved").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let retried = &mcp_results(&lines, "settle_task")[1]["result"];
    assert_ne!(retried["isError"], true, "{retried}");
    assert_eq!(
        retried["structuredContent"]["waitingFor"],
        json!("localMerge"),
        "{retried}"
    );
    let rebase_needed = retried["structuredContent"]["rebaseNeeded"]
        .as_str()
        .expect("rebaseNeeded message");
    assert!(
        rebase_needed.contains("not a fast-forward"),
        "{rebase_needed}"
    );
    assert!(rebase_needed.contains("rebase"), "{rebase_needed}");

    wait_until(
        || {
            events(fixture, started.task.id)
                .iter()
                .filter(|event| matches!(event.kind, TaskEventKind::LocalMergeCardPosted { .. }))
                .count()
                == 2
        },
        "the discard-only merge card",
    )
    .await;
    let merge_cards = events(fixture, started.task.id)
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::LocalMergeCardPosted {
                card_id, base_head, ..
            } => Some((*card_id, base_head.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(merge_cards.len(), 2, "{merge_cards:?}");
    assert_eq!(merge_cards[1].1, Some(moved_base.clone()));
    let old = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.id == started.card.id)
        .expect("original merge card");
    assert!(
        matches!(
            &old.shape,
            CardShape::Decision {
                expired_at_ms: Some(_),
                answer: None,
                ..
            }
        ),
        "{old:?}"
    );
    let discard_only = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.id == merge_cards[1].0)
        .expect("discard-only merge card");
    let CardShape::Decision {
        options,
        answer: None,
        expired_at_ms: None,
    } = &discard_only.shape
    else {
        panic!("discard-only card is not an open decision: {discard_only:?}");
    };
    let option_ids = options
        .iter()
        .map(|option| option.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(option_ids, vec!["discard"], "{options:?}");
    assert!(
        discard_only
            .body_html
            .contains("Rebase onto main to land this; Discard is still available"),
        "{}",
        discard_only.body_html
    );
    let body = &discard_only.body_html;
    let positions = [
        "would not be a fast-forward onto <code>main</code>",
        "Rebase onto main to land this",
        "What changed: 1 commit",
        "Add hello.txt",
        "branch <code>",
        "Discarding removes the task branch",
    ]
    .map(|part| body.find(part).expect(part));
    assert!(positions.is_sorted(), "{body}");
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        moved_base
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &started.branch]),
        started.head
    );

    git_output(&worktree, &["rebase", "main"]);
    let rebased_head = git_output(&repo, &["rev-parse", &started.branch]);
    assert_ne!(rebased_head, started.head);

    fixture.post_user("the task was rebased").await;
    wait_until(
        || {
            events(fixture, started.task.id).iter().any(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::LocalMergeCardPosted { head, .. } if *head == rebased_head
                )
            })
        },
        "the rebased merge card",
    )
    .await;

    let merge_cards = events(fixture, started.task.id)
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::LocalMergeCardPosted {
                card_id, base_head, ..
            } => Some((*card_id, base_head.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(merge_cards.len(), 3, "{merge_cards:?}");
    assert_eq!(merge_cards[2].1, Some(moved_base));
    let rebased = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.id == merge_cards[2].0)
        .expect("rebased merge card");
    let CardShape::Decision { options, .. } = &rebased.shape else {
        panic!("rebased card is not a decision: {rebased:?}");
    };
    let option_ids = options
        .iter()
        .map(|option| option.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(option_ids, vec!["land", "discard"], "{options:?}");

    stop_started(started).await;
}

#[tokio::test]
async fn settling_an_externally_landed_task_expires_the_open_merge_card() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the work is already in the target branch"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    git_output(&repo, &["merge", "--ff-only", &started.head]);

    fixture.post_user("the work was landed externally").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the externally landed task to settle",
    )
    .await;

    let old = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.id == started.card.id)
        .expect("original merge card");
    assert!(
        matches!(
            &old.shape,
            CardShape::Decision {
                answer: None,
                expired_at_ms: Some(_),
                ..
            }
        ),
        "{old:?}"
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

#[tokio::test]
async fn resetting_the_branch_to_the_target_keeps_the_pinned_head_when_the_card_expires() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the branch was reset onto the target"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    git_output(&worktree, &["reset", "-q", "--hard", "main"]);
    assert_eq!(
        git_output(&repo, &["rev-parse", &started.branch]),
        started.base_head
    );

    fixture.post_user("the branch was reset").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the reset task to settle",
    )
    .await;

    let old = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.id == started.card.id)
        .expect("original merge card");
    assert!(
        matches!(
            &old.shape,
            CardShape::Decision {
                answer: None,
                expired_at_ms: Some(_),
                ..
            }
        ),
        "{old:?}"
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));

    stop_started(started).await;
}

#[tokio::test]
async fn a_target_rewrite_after_external_land_verification_keeps_the_head_and_reoffers_merge() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the work is already in the target branch"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn.clone(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q ' refs/crewdeck/kept/{}$' || exit 0\ngit -C '{}' update-ref refs/heads/main {}\n",
            started.task.id,
            repo.display(),
            started.base_head,
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    git_output(&repo, &["merge", "--ff-only", &started.head]);

    fixture.post_user("the work was landed externally").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let settled = &mcp_results(&lines, "settle_task")[1]["result"];

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(text.contains("target branch moved"), "{text}");
    assert!(text.contains("fresh local merge card"), "{text}");
    assert!(text.contains(&kept_ref(started.task.id)), "{text}");
    assert_ne!(task(fixture, started.task.id).state, TaskState::Done);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.base_head
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
    assert!(worktree.is_dir());
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));

    fixture.post_user("settle the task again").await;
    wait_until(
        || {
            cards(fixture, started.task.id).iter().any(|card| {
                card.id != started.card.id
                    && matches!(
                        &card.shape,
                        CardShape::Decision {
                            answer: None,
                            expired_at_ms: None,
                            ..
                        }
                    )
            })
        },
        "a fresh local merge card",
    )
    .await;

    stop_started(started).await;
}

#[tokio::test]
async fn settling_an_externally_landed_task_with_an_ignored_file_keeps_the_folder() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"the work is already in the target branch"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    std::fs::write(repo.join(".git/info/exclude"), ".env\n").unwrap();
    std::fs::write(worktree.join(".env"), "TOKEN=local\n").unwrap();
    assert_eq!(
        git_output(&worktree, &["status", "--ignored", "--porcelain"]),
        "!! .env"
    );
    git_output(&repo, &["merge", "--ff-only", &started.head]);

    fixture.post_user("the work was landed externally").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let results = mcp_results(&lines, "settle_task");
    let settled = &results[1]["result"];
    assert_ne!(settled["isError"], true, "{settled}");
    assert_eq!(
        settled["structuredContent"]["localMergeNotice"],
        json!(
            "the task is landed; its folder was kept because it holds ignored files the user may want"
        ),
        "{settled}"
    );
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the externally landed task to settle",
    )
    .await;

    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        started.head
    );
    assert!(worktree.is_dir());
    assert_eq!(
        std::fs::read_to_string(worktree.join(".env")).unwrap(),
        "TOKEN=local\n"
    );
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

#[tokio::test]
async fn settling_an_externally_landed_task_fails_when_cleanup_finds_new_changes() {
    let fixture = quick_fixture(
        &json!([
            create_spawn_turn(),
            immediate_turn(),
            settle_turn(),
            immediate_turn()
        ]),
        &json!([crew_commit_turn(), immediate_turn(), immediate_turn()]),
    )
    .await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    fixture
        .wait_for_assistant_log(|lines| received_prompts(lines).len() >= 2)
        .await;
    let created = fixture
        .tasks()
        .into_iter()
        .find(|task| task.title == "Add hello.txt")
        .expect("hello task");
    let branch = Git::local_branch_name(created.id);
    let repo = fixture.dir.path().join("repo");
    let head = git_output(&repo, &["rev-parse", &branch]);
    git_output(&repo, &["merge", "--ff-only", &head]);
    let session = fixture.sessions(created.id)[0].clone();
    let worktree = PathBuf::from(session.worktree_path.expect("worktree path"));
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("reference-transaction");
    let scratch = worktree
        .join("scratch.txt")
        .to_string_lossy()
        .replace('\\', "/");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q ' refs/crewdeck/kept/{}$' || exit 0\nprintf 'late\\n' > '{}'\n",
            created.id, scratch,
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fixture.post_user("finish the hello task").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let settled = &mcp_results(&lines, "settle_task")[0]["result"];

    assert_eq!(settled["isError"], true, "{settled}");
    let text = settled.to_string();
    assert!(text.contains("uncommitted changes"), "{text}");
    assert_eq!(task(&fixture, created.id).state, TaskState::Running);
    assert!(worktree.is_dir());
    assert_eq!(
        std::fs::read_to_string(worktree.join("scratch.txt")).unwrap(),
        "late\n"
    );
    assert!(ref_exists(&repo, &format!("refs/heads/{branch}")));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(created.id)]),
        head
    );

    fixture.stop(assistant, crew).await;
}

fn create_spawn_second_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add second.txt",
                "brief":"add second.txt to the repository"
            },"saveAs":"second"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{second.task.id}}",
                "prompt":"create second.txt and commit it"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn settle_second_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{second.task.id}}",
                "outcome":"done",
                "reason":"second.txt was committed"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_commit_second_turn() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"second.txt","contents":"second\n"},
            {"type":"run","program":"git","args":["add","second.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add second.txt"
            ]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed second.txt"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn steer_second_rebase_turn() -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"steer_crewmate","arguments":{
                "taskId":"{{second.task.id}}",
                "text":"rebase your task branch onto main"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn crew_rebase_turn() -> Value {
    json!({
        "steps":[
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "rebase","main"
            ]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"rebased onto main"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

const MOVED_TARGET_PROMPT: &str = "That Land moved the target branch";

fn local_merge_card_ids(fixture: &Fixture, task_id: TaskId) -> Vec<CardId> {
    events(fixture, task_id)
        .iter()
        .filter_map(|event| match &event.kind {
            TaskEventKind::LocalMergeCardPosted { card_id, .. } => Some(*card_id),
            _ => None,
        })
        .collect()
}

fn option_ids(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

#[tokio::test]
async fn landing_one_of_two_tasks_withdraws_land_from_the_other_and_offers_it_again_after_a_rebase()
{
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_turn(),
        create_spawn_second_turn(),
        settle_second_turn(),
        steer_second_rebase_turn(),
        settle_second_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let fixture = quick_fixture(&assistant_turns, &crew_turns).await;
    let (assistant, crew) = fixture.start().await;
    let repo = fixture.dir.path().join("repo");
    let base = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    fixture.post_user("add hello.txt").await;
    let (first, first_card) = wait_for_task_merge_card(&fixture, "Add hello.txt").await;
    fixture.replace_crew_script(&base_script(
        "crew-session-second",
        &json!([
            crew_commit_second_turn(),
            crew_rebase_turn(),
            immediate_turn()
        ]),
    ));
    fixture.post_user("add second.txt").await;
    let (second, second_card) = wait_for_task_merge_card(&fixture, "Add second.txt").await;
    let first_head = git_output(&repo, &["rev-parse", &Git::local_branch_name(first.id)]);
    let second_branch = Git::local_branch_name(second.id);
    let second_head = git_output(&repo, &["rev-parse", &second_branch]);
    assert_eq!(
        git_output(&repo, &["merge-base", &first_head, &second_head]),
        base
    );

    answer(&fixture, &first_card, "land").await;
    wait_until(
        || task(&fixture, first.id).state == TaskState::Done,
        "the first task to land",
    )
    .await;
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        first_head
    );

    let withdrawn = cards(&fixture, second.id)
        .into_iter()
        .find(|card| card.id == second_card.id)
        .expect("the replaced merge card");
    assert!(
        matches!(
            withdrawn.shape,
            CardShape::Decision {
                answer: None,
                expired_at_ms: Some(_),
                ..
            }
        ),
        "{withdrawn:?}"
    );
    let posted = local_merge_card_ids(&fixture, second.id);
    let discard_only = cards(&fixture, second.id)
        .into_iter()
        .find(|card| card.id == posted[1])
        .expect("the refreshed merge card");
    assert_eq!(option_ids(&discard_only), vec!["discard"]);
    assert_eq!(discard_only.title, second_card.title);
    assert!(
        discard_only.body_html.contains("Rebase onto main"),
        "{}",
        discard_only.body_html
    );

    let lines = fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains(MOVED_TARGET_PROMPT))
        })
        .await;
    let prompt = received_prompts(&lines)
        .into_iter()
        .find(|prompt| prompt.contains(MOVED_TARGET_PROMPT))
        .expect("moved target prompt");
    assert!(
        prompt.contains(&format!("\"Add second.txt\" ({})", second.id)),
        "{prompt}"
    );
    assert!(prompt.contains("rebase"), "{prompt}");

    wait_until(
        || local_merge_card_ids(&fixture, second.id).len() == 3,
        "the merge card after the rebase",
    )
    .await;
    let rebased_head = git_output(&repo, &["rev-parse", &second_branch]);
    assert_ne!(rebased_head, second_head);
    let fresh_id = local_merge_card_ids(&fixture, second.id)[2];
    let fresh = cards(&fixture, second.id)
        .into_iter()
        .find(|card| card.id == fresh_id)
        .expect("the fresh merge card");
    assert_eq!(option_ids(&fresh), vec!["land", "discard"]);

    answer(&fixture, &fresh, "land").await;
    wait_until(
        || task(&fixture, second.id).state == TaskState::Done,
        "the second task to land",
    )
    .await;
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        rebased_head
    );
    assert!(
        events(&fixture, second.id)
            .iter()
            .all(|event| !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
    );

    fixture.stop(assistant, crew).await;
}

struct TwoMergeCards {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    repo: PathBuf,
    first: Task,
    first_card: Card,
    first_head: String,
    second: Task,
    second_card: Card,
    second_worktree: PathBuf,
}

async fn start_two_merge_cards(next_turn: Value) -> TwoMergeCards {
    start_two_merge_cards_with(next_turn, json!({})).await
}

async fn start_two_merge_cards_with(next_turn: Value, first_session_close: Value) -> TwoMergeCards {
    let assistant_turns = json!([
        create_spawn_turn(),
        settle_turn(),
        create_spawn_second_turn(),
        settle_second_turn(),
        next_turn,
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let fixture = quick_fixture(&assistant_turns, &crew_turns).await;
    let mut first_script = base_script("crew-session", &crew_turns);
    first_script["sessionClose"] = first_session_close;
    fixture.replace_crew_script(&first_script);
    let (assistant, crew) = fixture.start().await;
    let repo = fixture.dir.path().join("repo");
    fixture.post_user("add hello.txt").await;
    let (first, first_card) = wait_for_task_merge_card(&fixture, "Add hello.txt").await;
    fixture.replace_crew_script(&base_script(
        "crew-session-second",
        &json!([crew_commit_second_turn(), immediate_turn()]),
    ));
    fixture.post_user("add second.txt").await;
    let (second, second_card) = wait_for_task_merge_card(&fixture, "Add second.txt").await;
    let first_head = git_output(&repo, &["rev-parse", &Git::local_branch_name(first.id)]);
    let second_worktree = PathBuf::from(
        fixture.sessions(second.id)[0]
            .worktree_path
            .clone()
            .expect("worktree path"),
    );
    TwoMergeCards {
        fixture,
        assistant,
        crew,
        repo,
        first,
        first_card,
        first_head,
        second,
        second_card,
        second_worktree,
    }
}

async fn overtaken_line(fixture: &Fixture, task: &Task) -> String {
    let lines = fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains(MOVED_TARGET_PROMPT))
        })
        .await;
    let marker = format!("\"{}\" ({}) in project ", task.title, task.id);
    received_prompts(&lines)
        .iter()
        .filter_map(|prompt| prompt.split_once(MOVED_TARGET_PROMPT))
        .flat_map(|(_, guidance)| guidance.lines())
        .find(|line| line.contains(&marker))
        .expect("guidance for the overtaken task")
        .to_owned()
}

fn assert_withdrawn_without_replacement(started: &TwoMergeCards) {
    let card = cards(&started.fixture, started.second.id)
        .into_iter()
        .find(|card| card.id == started.second_card.id)
        .expect("the overtaken merge card");
    assert!(
        matches!(
            card.shape,
            CardShape::Decision {
                answer: None,
                expired_at_ms: Some(_),
                ..
            }
        ),
        "{card:?}"
    );
    assert_eq!(
        local_merge_card_ids(&started.fixture, started.second.id),
        vec![started.second_card.id]
    );
}

#[tokio::test]
async fn landing_withdraws_the_other_merge_card_while_its_worktree_head_is_detached() {
    let started = start_two_merge_cards(immediate_turn()).await;
    let fixture = &started.fixture;
    git_output(&started.second_worktree, &["checkout", "-q", "--detach"]);

    answer(fixture, &started.first_card, "land").await;
    let line = overtaken_line(fixture, &started.second).await;

    assert_eq!(task(fixture, started.first.id).state, TaskState::Done);
    assert_withdrawn_without_replacement(&started);
    assert!(line.contains("rebase"), "{line}");

    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn landing_on_the_second_target_of_a_task_asks_for_no_rebase_there() {
    let started = start_two_merge_cards(immediate_turn()).await;
    let fixture = &started.fixture;
    fixture
        .store
        .writer()
        .record_task_pull_request_opened(
            started.second.id,
            OpenedPullRequest {
                target: "dev".to_owned(),
                branch: Git::branch_name(started.second.id),
                head: "own".to_owned(),
                task_head: "own".to_owned(),
                draft: true,
                url: "https://github.com/acme/demo/pull/1".to_owned(),
                number: 1,
            },
        )
        .await
        .expect("first pull request into dev");

    answer(fixture, &started.first_card, "land").await;
    let landed = || task(fixture, started.first.id).state == TaskState::Done;
    wait_until(landed, "the landing").await;
    fixture.post_user("what is next?").await;
    let lines = fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("what is next?"))
        })
        .await;
    let prompts = received_prompts(&lines).join("\n");
    assert!(!prompts.contains(MOVED_TARGET_PROMPT), "{prompts}");

    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

async fn overtaken_line_in_a_cloud_project(close_local_worker: bool) -> String {
    let started = start_two_merge_cards(immediate_turn()).await;
    make_cloud_project(&started.fixture).await;
    if close_local_worker {
        started
            .crew
            .close(started.fixture.sessions(started.second.id)[0].id)
            .await
            .expect("close the second worker");
    }
    answer(&started.fixture, &started.first_card, "land").await;
    let line = overtaken_line(&started.fixture, &started.second).await;
    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
    line
}

#[tokio::test]
async fn an_overtaken_task_for_a_cloud_worker_is_settled_before_the_rebase() {
    let line = overtaken_line_in_a_cloud_project(true).await;
    assert!(line.contains("settle_task"), "{line}");
    assert!(line.contains("rebaseNeeded"), "{line}");
    assert!(!line.contains("in its own worktree"), "{line}");
}

#[test]
fn an_overtaken_task_with_an_open_local_worker_keeps_the_local_steps() {
    run_with_three_quarters_of_the_stack(async {
        let line = overtaken_line_in_a_cloud_project(false).await;
        assert!(line.contains("in its own worktree"), "{line}");
        assert!(line.contains("`main`"), "{line}");
        assert!(!line.contains("rebaseNeeded"), "{line}");
    });
}

#[tokio::test]
async fn landing_withdraws_an_unreviewed_card_that_can_still_fast_forward() {
    let started = start_two_merge_cards(immediate_turn()).await;
    let fixture = &started.fixture;
    git_output(
        &started.second_worktree,
        &[
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "rebase",
            "-q",
            &started.first_head,
        ],
    );
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    git_output(&started.repo, &["merge", "--ff-only", &started.first_head]);

    answer(fixture, &started.first_card, "land").await;
    let line = overtaken_line(fixture, &started.second).await;

    assert_withdrawn_without_replacement(&started);
    assert!(line.contains("settle_task"), "{line}");
    assert!(!line.contains("rebase"), "{line}");

    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

fn retry_first_settle_turn() -> Value {
    json!({
        "steps":[
            {"type":"sleepMs","ms":3000},
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"finish the answered land"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

async fn settle_first_after_a_blocked_land(started: &TwoMergeCards) -> Value {
    let fixture = &started.fixture;
    let lock = started.repo.join(".git").join("index.lock");
    std::fs::write(&lock, "").expect("lock the index");

    answer(fixture, &started.first_card, "land").await;
    fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("crewdeck could not finish it"))
        })
        .await;
    std::fs::remove_file(&lock).expect("unlock the index");
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 3)
        .await;
    mcp_results(&lines, "settle_task")[2]["result"].clone()
}

#[tokio::test]
async fn a_settle_that_fails_after_the_merge_still_reports_the_overtaken_task() {
    let started =
        start_two_merge_cards_with(retry_first_settle_turn(), json!({"exitFirst": true})).await;
    let fixture = &started.fixture;

    let settled = settle_first_after_a_blocked_land(&started).await;

    assert_eq!(settled["isError"], true, "{settled}");
    assert!(
        events(fixture, started.first.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    let message = settled["content"][0]["text"].as_str().expect("error text");
    assert!(
        message.contains(&started.second.id.to_string()),
        "{message}"
    );

    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

#[test]
fn a_land_finished_by_settle_task_reports_the_overtaken_task() {
    run_with_three_quarters_of_the_stack(async {
        let started = start_two_merge_cards(retry_first_settle_turn()).await;
        let fixture = &started.fixture;

        let settled = settle_first_after_a_blocked_land(&started).await;

        assert_eq!(
            settled["structuredContent"]["finishedByLocalMerge"], true,
            "{settled}"
        );
        let overtaken = settled["structuredContent"]["overtakenTasks"]
            .as_str()
            .expect("overtaken tasks");
        assert!(
            overtaken.contains(&started.second.id.to_string()),
            "{overtaken}"
        );
        assert!(overtaken.contains("rebase"), "{overtaken}");
        let posted = local_merge_card_ids(fixture, started.second.id);
        let discard_only = cards(fixture, started.second.id)
            .into_iter()
            .find(|card| Some(&card.id) == posted.last())
            .expect("the refreshed merge card");
        assert_eq!(option_ids(&discard_only), vec!["discard"]);

        let TwoMergeCards {
            fixture,
            assistant,
            crew,
            ..
        } = started;
        fixture.stop(assistant, crew).await;
    });
}

async fn assert_a_deletion_survives_discard_and_start_again(
    fixture: &Fixture,
    task_id: TaskId,
    worktree: &Path,
    deleted: &str,
) {
    let posted = local_merge_card_ids(fixture, task_id);
    assert_eq!(posted.len(), 2);
    let card = cards(fixture, task_id)
        .into_iter()
        .find(|card| card.id == posted[1])
        .expect("the replaced merge card");
    std::fs::remove_file(worktree.join(deleted)).expect("delete a tracked file");

    answer(fixture, &card, "discard").await;
    wait_until(
        || task(fixture, task_id).state == TaskState::Done,
        "the discard to finish",
    )
    .await;

    let saved = events(fixture, task_id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalDiscarded {
                base,
                head,
                saved_head,
                ..
            } => Some(SavedStart {
                from_task_id: task_id,
                base,
                head,
                start: saved_head.expect("saved head"),
            }),
            _ => None,
        })
        .expect("discarded event");
    assert_ne!(saved.start, saved.head);
    let again = Git::new(
        fixture.dir.path().join("repo"),
        fixture.dir.path().join("again"),
    )
    .create_worktree_from_saved(TaskId::new(), &saved)
    .await
    .expect("start again from the saved work");
    assert!(again.path.is_dir());
    assert!(!again.path.join(deleted).exists());
}

#[tokio::test]
async fn a_deletion_is_saved_by_discard_after_another_task_landed() {
    let started = start_two_merge_cards(immediate_turn()).await;
    let fixture = &started.fixture;
    answer(fixture, &started.first_card, "land").await;
    wait_until(
        || {
            task(fixture, started.first.id).state == TaskState::Done
                && local_merge_card_ids(fixture, started.second.id).len() == 2
        },
        "the first task to land",
    )
    .await;

    assert_a_deletion_survives_discard_and_start_again(
        fixture,
        started.second.id,
        &started.second_worktree,
        "second.txt",
    )
    .await;

    let TwoMergeCards {
        fixture,
        assistant,
        crew,
        ..
    } = started;
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_deletion_is_saved_by_discard_after_the_target_moved() {
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    std::fs::write(repo.join("base.txt"), "target moved\n").unwrap();
    git_output(&repo, &["add", "base.txt"]);
    git_output(&repo, &["commit", "-m", "move target"]);
    fixture.post_user("the target branch moved").await;
    wait_until(
        || local_merge_card_ids(fixture, started.task.id).len() == 2,
        "the card for the moved target",
    )
    .await;

    assert_a_deletion_survives_discard_and_start_again(
        fixture,
        started.task.id,
        &session_worktree(&started),
        "hello.txt",
    )
    .await;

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

    assert_eq!(
        git_output(&repo, &["rev-parse", &format!("{kept}^")]),
        started.head
    );
    assert_eq!(
        git_output(&repo, &["show", &format!("{kept}:hello.txt")]),
        "hello"
    );
    assert_eq!(
        git_output(&repo, &["show", &format!("{kept}:scratch.txt")]),
        "not committed"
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
        (started.card.id, started.head.clone(), kept.clone())
    );
    let receipt = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Discarded: {}", started.task.title))
        .expect("discard receipt");
    assert!(receipt.body_html.contains(&kept), "{}", receipt.body_html);

    stop_started(started).await;
}

#[tokio::test]
async fn discard_keeps_a_ref_even_when_the_target_already_contains_the_work() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    git_output(&repo, &["merge", "--ff-only", &started.head]);

    answer(fixture, &started.card, "discard").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the discard to finish",
    )
    .await;

    let kept = kept_ref(started.task.id);
    assert_eq!(git_output(&repo, &["rev-parse", &kept]), started.head);
    assert!(!worktree.exists());
    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    let receipt = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Discarded: {}", started.task.title))
        .expect("discard receipt");
    assert!(receipt.body_html.contains(&kept), "{}", receipt.body_html);

    stop_started(started).await;
}

#[tokio::test]
async fn a_successful_land_with_a_note_wakes_the_assistant_with_the_outcome() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let note = "please close the loop";

    answer_with_note(fixture, &started.card, "land", Some(note)).await;
    let marker = format!("({})", started.task.id);
    let lines = fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck carried it out") && prompt.contains(&marker)
            })
        })
        .await;
    let prompt = received_prompts(&lines)
        .into_iter()
        .find(|prompt| {
            prompt.contains("crewdeck carried it out")
                && prompt.contains(&format!("({})", started.task.id))
        })
        .expect("successful merge prompt");

    assert!(prompt.contains("Chosen option: Land (land)"), "{prompt}");
    assert!(
        prompt.contains("crewdeck landed the task branch into the target branch"),
        "{prompt}"
    );
    assert!(prompt.contains(&kept_ref(started.task.id)), "{prompt}");
    assert!(
        prompt.contains(&format!("The user added this note:\n{note}")),
        "{prompt}"
    );
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the land to finish",
    )
    .await;

    stop_started(started).await;
}

fn create_spawn_on_turn(base: &str) -> Value {
    json!({
        "steps":[
            {"type":"mcpCall","tool":"create_task","arguments":{
                "title":"Add hello.txt",
                "brief":"add hello.txt to the repository"
            },"saveAs":"created"},
            {"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                "taskId":"{{created.task.id}}",
                "prompt":"create hello.txt and commit it",
                "base":base
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

#[tokio::test]
async fn discard_through_an_answered_card_does_not_need_the_deleted_base() {
    let assistant_turns = json!([
        create_spawn_on_turn("feature-x"),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]);
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let fixture = quick_fixture(&assistant_turns, &crew_turns).await;
    let repo = fixture.dir.path().join("repo");
    git_output(&repo, &["checkout", "-b", "feature-x"]);
    std::fs::write(
        repo.join("feature.txt"),
        "feature base
",
    )
    .unwrap();
    git_output(&repo, &["add", "feature.txt"]);
    git_output(&repo, &["commit", "-m", "feature base"]);
    git_output(&repo, &["checkout", "main"]);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (merge_task, card) = wait_for_merge_card(&fixture).await;
    let branch = Git::local_branch_name(merge_task.id);
    let head = git_output(&repo, &["rev-parse", &branch]);
    git_output(
        &repo,
        &["merge-base", "--is-ancestor", "feature-x", &branch],
    );
    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(merge_task.id.to_string());
    git_output(&repo, &["branch", "-D", "feature-x"]);

    answer(&fixture, &card, "discard").await;
    wait_until(
        || task(&fixture, merge_task.id).state == TaskState::Done,
        "the discard to finish",
    )
    .await;

    let kept = kept_ref(merge_task.id);
    assert_eq!(git_output(&repo, &["rev-parse", &kept]), head);
    assert!(!ref_exists(&repo, &format!("refs/heads/{branch}")));
    assert!(!worktree.exists());
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_partially_cleaned_discard_is_retried_without_a_false_refusal() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"sleepMs","ms":3000},
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"finish the answered discard"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let lock = repo
        .join(".git")
        .join("refs")
        .join("heads")
        .join(format!("{}.lock", Git::local_branch_name(started.task.id)));
    if let Some(parent) = lock.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&lock, "").unwrap();

    answer(fixture, &started.card, "discard").await;
    let marker = format!("({})", started.task.id);
    fixture
        .wait_for_assistant_log(move |lines| {
            received_prompts(lines).iter().any(|prompt| {
                prompt.contains("crewdeck could not finish it") && prompt.contains(&marker)
            })
        })
        .await;
    assert!(!worktree.exists());
    assert!(ref_exists(&repo, &format!("refs/heads/{}", started.branch)));
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }) })
    );
    assert!(
        cards(fixture, started.task.id)
            .iter()
            .all(|card| { card.title != format!("Could not discard {}", started.task.title) })
    );
    std::fs::remove_file(&lock).unwrap();

    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the retried discard to finish",
    )
    .await;

    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert!(
        events(fixture, started.task.id)
            .iter()
            .all(|event| { !matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }) })
    );
    assert!(
        events(fixture, started.task.id)
            .iter()
            .any(|event| { matches!(event.kind, TaskEventKind::LocalDiscarded { .. }) })
    );
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

#[tokio::test]
async fn a_partially_cleaned_discard_with_a_moved_branch_refuses_accurately() {
    let retry_settle_turn = json!({
        "steps":[
            {"type":"mcpCall","tool":"settle_task","arguments":{
                "taskId":"{{created.task.id}}",
                "outcome":"done",
                "reason":"finish the answered discard"
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    });
    let started = start_merge_card_with(&json!([
        create_spawn_turn(),
        settle_turn(),
        retry_settle_turn,
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    let hooks = repo.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("reference-transaction");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n\
             [ \"$1\" = committed ] || exit 0\n\
             grep -q ' refs/crewdeck/kept/{task}$' || exit 0\n\
             late=$(git commit-tree -p {head} -m late {head}^{{tree}})\n\
             git update-ref refs/heads/{branch} \"$late\" {head}\n",
            task = started.task.id,
            head = started.head,
            branch = started.branch,
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    answer(fixture, &started.card, "discard").await;
    wait_until(
        || {
            events(fixture, started.task.id)
                .iter()
                .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
                && cards(fixture, started.task.id)
                    .iter()
                    .any(|card| card.title == format!("Could not discard {}", started.task.title))
        },
        "the moved-branch refusal",
    )
    .await;

    let late = git_output(
        &repo,
        &["rev-parse", &format!("refs/heads/{}", started.branch)],
    );
    assert_ne!(late, started.head);
    assert!(!worktree.exists());
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );
    assert_eq!(task(fixture, started.task.id).state, TaskState::Waiting);
    let refusal = events(fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalMergeRefused {
                expected_head,
                actual_head,
                reason,
                action,
                ..
            } => Some((expected_head, actual_head, reason, action)),
            _ => None,
        })
        .expect("refusal event");
    assert_eq!(refusal.0, started.head);
    assert_eq!(refusal.1.as_deref(), Some(late.as_str()));
    assert_eq!(refusal.3, LocalMergeAction::Discard);
    assert!(
        refusal.2.contains("the task worktree was already removed"),
        "{}",
        refusal.2
    );
    assert!(
        refusal.2.contains(&format!("now points at {late}")),
        "{}",
        refusal.2
    );
    assert!(refusal.2.contains("was left untouched"), "{}", refusal.2);
    assert!(
        refusal.2.contains(&kept_ref(started.task.id)),
        "{}",
        refusal.2
    );
    let note = cards(fixture, started.task.id)
        .into_iter()
        .find(|card| card.title == format!("Could not discard {}", started.task.title))
        .expect("refusal note");
    assert!(
        note.body_html
            .contains("the task worktree was already removed"),
        "{}",
        note.body_html
    );
    assert!(
        note.body_html
            .contains("branch and its current commits were left untouched"),
        "{}",
        note.body_html
    );
    assert!(
        !note.body_html.contains("Nothing was merged or deleted"),
        "{}",
        note.body_html
    );

    stop_started(started).await;
}

#[tokio::test]
async fn a_redelivered_land_after_partial_cleanup_removes_the_remaining_branch() {
    let started = start_merge_card().await;
    let fixture = &started.fixture;
    let repo = fixture.dir.path().join("repo");
    let worktree = session_worktree(&started);
    git_output(&repo, &["merge", "--ff-only", &started.head]);
    fixture
        .store
        .writer()
        .record_local_merged(
            started.task.id,
            started.card.id,
            LocalMergeDetails {
                branch: started.branch.clone(),
                base: "main".to_owned(),
                head: started.head.clone(),
            },
        )
        .await
        .expect("record the earlier merge");
    let session = fixture.sessions(started.task.id)[0].id;
    started
        .crew
        .close(session)
        .await
        .expect("close the crewmate");
    git_output(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            worktree.to_str().expect("worktree path"),
        ],
    );

    answer(fixture, &started.card, "land").await;
    wait_until(
        || task(fixture, started.task.id).state == TaskState::Done,
        "the partial land cleanup to settle",
    )
    .await;

    assert!(!ref_exists(
        &repo,
        &format!("refs/heads/{}", started.branch)
    ));
    assert!(!ref_exists(
        &repo,
        &format!("refs/crewdeck/tasks/{}", started.task.id)
    ));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        started.head
    );

    stop_started(started).await;
}

fn take_file_away(fixture: &Fixture, head: &str) -> (std::net::TcpListener, [PathBuf; 2]) {
    let repo = fixture.dir.path().join("repo");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    listener.set_nonblocking(true).expect("nonblocking");
    let silent = format!("git://{}/r.git", listener.local_addr().expect("address"));
    for (key, value) in [
        ("remote.origin.url", silent.as_str()),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
    ] {
        git_output(&repo, &["config", key, value]);
    }
    let blob = git_output(&repo, &["rev-parse", &format!("{head}:hello.txt")]);
    let object = repo.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let aside = fixture.dir.path().join("object");
    std::fs::rename(&object, &aside).expect("take the file away");
    (listener, [aside, object])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quit_during_the_fetch_for_a_land_keeps_the_answer() {
    let StartedMerge {
        fixture,
        assistant,
        crew,
        task: landing,
        card,
        head,
        ..
    } = start_merge_card().await;
    fixture
        .wait_for_assistant_log(|lines| !mcp_results(lines, "settle_task").is_empty())
        .await;
    let repo = fixture.dir.path().join("repo");
    git_output(&repo, &["switch", "-q", "-c", "elsewhere"]);
    let checkout = fixture.dir.path().join("checkout");
    let checkout = checkout.to_string_lossy();
    git_output(&repo, &["worktree", "add", "-q", &checkout, "main"]);
    let (origin, [aside, object]) = take_file_away(&fixture, &head);
    answer(&fixture, &card, "land").await;
    let mut connection = None;
    wait_until(
        || {
            connection = connection.take().or_else(|| origin.accept().ok());
            connection.is_some()
        },
        "the fetch to start",
    )
    .await;

    crew.stop_deliveries();
    assistant.shutdown().await.expect("assistant shutdown");
    crew.shutdown().await;
    drop(crew);

    let was_refused = |fixture: &Fixture| {
        events(fixture, landing.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMergeRefused { .. }))
    };
    assert!(!was_refused(&fixture));
    assert_ne!(git_output(&repo, &["rev-parse", "main"]), head);

    std::fs::rename(aside, object).expect("bring the file back");
    let (assistant, crew) = fixture.start().await;
    wait_until(
        || task(&fixture, landing.id).state == TaskState::Done,
        "the answered land after the restart",
    )
    .await;

    assert_eq!(git_output(&repo, &["rev-parse", "main"]), head);
    assert!(!was_refused(&fixture));
    fixture.stop(assistant, crew).await;
}

async fn target_task(fixture: &Fixture) -> TaskWorktree {
    let dir = fixture.dir.path();
    let target = Git::new(dir.join("repo"), dir.join("worktrees"))
        .create_worktree(TaskId::new(), "main")
        .await
        .expect("target task");
    commit_file(&target.path, "target.txt");
    target
}

fn commit_file(dir: &Path, name: &str) {
    std::fs::write(dir.join(name), "content\n").expect("write a file");
    run_git(dir, &["add", name]);
    run_git(dir, &["commit", "-q", "-m", name]);
}

fn rebase_onto_the_named_target(text: &str, before: &str, worktree: &Path, target: &TaskWorktree) {
    let name = text
        .split_once(before)
        .and_then(|(_, rest)| rest.split('`').next())
        .expect("a named target");
    run_git(worktree, &["rebase", "-q", name]);
    let target_head = git_output(&target.path, &["rev-parse", "HEAD"]);
    run_git(
        worktree,
        &["merge-base", "--is-ancestor", &target_head, "HEAD"],
    );
}

#[tokio::test]
async fn a_local_crewmate_can_rebase_onto_the_task_branch_it_is_told() {
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let fixture = quick_fixture(&json!([]), &crew_turns).await;
    let target = target_task(&fixture).await;
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            create_spawn_on_turn(&target.local_branch()),
            settle_turn(),
            settle_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (stacked, card) = wait_for_merge_card(&fixture).await;
    assert!(events(&fixture, stacked.id).iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::LocalMergeCardPosted { base, .. } if *base == target.branch
    )));

    commit_file(&target.path, "later.txt");
    answer(&fixture, &card, "land").await;

    let refusal = wait_for_refusal_prompt(&fixture, stacked.id).await;
    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let settled = &mcp_results(&lines, "settle_task")[1]["result"];
    let steps = settled["structuredContent"]["rebaseNeeded"]
        .as_str()
        .expect("rebase steps");
    let worktree = PathBuf::from(
        fixture.sessions(stacked.id)[0]
            .worktree_path
            .clone()
            .expect("worktree path"),
    );
    let own_head = git_output(&worktree, &["rev-parse", "HEAD"]);
    for text in [refusal.as_str(), steps] {
        run_git(&worktree, &["reset", "-q", "--hard", &own_head]);
        rebase_onto_the_named_target(text, "onto the current target branch `", &worktree, &target);
    }
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_task_started_again_can_rebase_onto_the_task_branch_it_is_told() {
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let fixture = quick_fixture(&json!([]), &crew_turns).await;
    let target = target_task(&fixture).await;
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            create_spawn_on_turn(&target.branch),
            settle_turn(),
            immediate_turn()
        ]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (stacked, card) = wait_for_merge_card(&fixture).await;
    answer(&fixture, &card, "discard").await;
    wait_until(
        || task(&fixture, stacked.id).state == TaskState::Done,
        "the discard to finish",
    )
    .await;
    assistant
        .finish(std::future::ready(()))
        .await
        .expect("assistant stop");
    crew.shutdown().await;
    drop(crew);
    commit_file(&target.path, "later.txt");

    let saved = events(&fixture, stacked.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalDiscarded {
                base,
                head,
                saved_head,
                ..
            } => Some(SavedStart {
                from_task_id: stacked.id,
                base,
                head,
                start: saved_head.expect("saved head"),
            }),
            _ => None,
        })
        .expect("discarded event");
    assert_eq!(saved.base, target.branch);
    let (again, _) = fixture
        .store
        .writer()
        .start_task_again(saved)
        .await
        .expect("start again");
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            {
                "steps":[{"type":"mcpCall","tool":"spawn_crewmate","arguments":{
                    "taskId":again.id,
                    "prompt":"finish it",
                    "base":target.local_branch()
                }}],
                "response":{"stopReason":"end_turn","usage":null}
            },
            immediate_turn()
        ]),
    ));
    fixture.replace_crew_script(&base_script(
        "crew-session-again",
        &json!([immediate_turn()]),
    ));
    let (assistant, crew) = fixture.start().await;

    let is_note = |prompt: &String| prompt.contains("The work lands on `");
    let crew_lines = fixture
        .wait_for_crew_log(move |lines| received_prompts(lines).iter().any(is_note))
        .await;
    let assistant_lines = fixture
        .wait_for_assistant_log(move |lines| received_prompts(lines).iter().any(is_note))
        .await;
    let worktree = fixture
        .dir
        .path()
        .join("worktrees")
        .join(again.id.to_string());
    let own_head = git_output(&worktree, &["rev-parse", "HEAD"]);
    for lines in [crew_lines, assistant_lines] {
        let note = received_prompts(&lines)
            .into_iter()
            .find(is_note)
            .expect("the note about the saved work");
        run_git(&worktree, &["reset", "-q", "--hard", &own_head]);
        rebase_onto_the_named_target(&note, "The work lands on `", &worktree, &target);
    }
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_cloud_crewmate_is_told_the_shared_name_of_a_task_branch() {
    let fixture = quick_fixture(&json!([]), &json!([])).await;
    let target = target_task(&fixture).await;
    make_cloud_project(&fixture).await;
    let pushed = format!("HEAD:refs/heads/{}", target.branch);
    run_git(&target.path, &["push", "-q", "origin", &pushed]);
    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([
            create_spawn_on_turn(&target.local_branch()),
            settle_turn(),
            settle_turn(),
            immediate_turn()
        ]),
    ));
    let mut crew_script = base_script("crew-session", &json!([cloud_work_turn(&fixture)]));
    crew_script["configOptions"] = cloud_options();
    fixture.replace_crew_script(&crew_script);
    let work = fixture.dir.path().join("vm-work.sh");
    let shell = std::fs::read_to_string(&work).expect("vm script");
    let start = format!("origin/{}", target.branch);
    std::fs::write(&work, shell.replace("origin/main", &start)).expect("vm script");
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (_, card) = wait_for_merge_card(&fixture).await;

    commit_file(&target.path, "later.txt");
    answer(&fixture, &card, "land").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| mcp_results(lines, "settle_task").len() >= 2)
        .await;
    let settled = &mcp_results(&lines, "settle_task")[1]["result"];
    let steps = settled["structuredContent"]["rebaseNeeded"]
        .as_str()
        .expect("rebase steps");
    assert!(steps.contains(&target.branch), "{steps}");
    let told = received_prompts(&lines).join("\n") + steps;
    assert!(!told.contains(&target.local_branch()), "{told}");
    fixture.stop(assistant, crew).await;
}

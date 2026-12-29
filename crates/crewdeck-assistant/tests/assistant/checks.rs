use std::path::PathBuf;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::Git;
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardShape, FinishMode, Task, TaskEventKind, TaskId, TaskState,
};
use serde_json::{Value, json};

use crate::finish::{
    answer, cards, create_spawn_turn, crew_commit_turn, events, quick_fixture, ref_exists, run_git,
    settle_turn, task, wait_until,
};
use crate::support::{
    FakeGh, Fixture, fake_program_path, git_output, immediate_turn, mcp_results, read_log_lines,
    received_prompts,
};

const FAILED: &str = "A required check failed: Add hello.txt";
const MERGE: &str = "Merge \"Add hello.txt\"?";
const NEEDS_FIX: &str = "git cat-file -e HEAD:fixed.txt";
const NEEDS_REF: &str = "git show-ref --verify refs/heads/ready";

struct Running {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    task: Task,
}

impl Running {
    async fn start(fixture: Fixture) -> Self {
        let (assistant, crew) = fixture.start().await;
        fixture.post_user("add hello.txt").await;
        wait_until(|| !fixture.tasks().is_empty(), "the task").await;
        let task = fixture.tasks().remove(0);
        Self {
            fixture,
            assistant,
            crew,
            task,
        }
    }

    fn repo(&self) -> PathBuf {
        self.fixture.dir.path().join("repo")
    }

    async fn card(&self, title: &str) -> Card {
        let found = || {
            self.fixture
                .read(|reader| reader.open_decisions(self.task.id))
                .into_iter()
                .find(|card| card.title == title)
        };
        wait_until(|| found().is_some(), title).await;
        found().expect("card")
    }

    fn history(&self) -> Vec<String> {
        history(&self.fixture, self.task.id)
    }

    async fn stop(self) {
        self.fixture.stop(self.assistant, self.crew).await;
    }
}

fn history(fixture: &Fixture, task_id: TaskId) -> Vec<String> {
    events(fixture, task_id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::ChecksStarted { commands, .. } => {
                Some(format!("started {}", commands.join(", ")))
            }
            TaskEventKind::ChecksEnded { failed, .. } => {
                Some(format!("ended [{}]", failed.join(", ")))
            }
            TaskEventKind::LocalMerged { .. } => Some("merged".to_owned()),
            TaskEventKind::PullRequestOpened { .. } => Some("pull request".to_owned()),
            _ => None,
        })
        .collect()
}

async fn add_check(fixture: &Fixture, command: &str) {
    fixture
        .store
        .writer()
        .add_project_check(fixture.project.id, command.parse().expect("command"), 30)
        .await
        .expect("add check");
}

async fn fixture_with(
    commands: &[&str],
    assistant_turns: &[Value],
    crew_turns: &[Value],
) -> Fixture {
    let mut turns = assistant_turns.to_vec();
    turns.extend((0..6).map(|_| immediate_turn()));
    let mut crew = crew_turns.to_vec();
    crew.extend((0..3).map(|_| immediate_turn()));
    let fixture = quick_fixture(&json!(turns), &json!(crew)).await;
    for command in commands {
        add_check(&fixture, command).await;
    }
    fixture
}

fn steer_turn() -> Value {
    json!({
        "steps":[{"type":"mcpCall","tool":"steer_crewmate","arguments":{
            "taskId":"{{created.task.id}}",
            "text":"the check needs fixed.txt; add and commit it"
        }}],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn fix_turn() -> Value {
    json!({
        "steps":[
            {"type":"writeFile","path":"fixed.txt","contents":"fixed\n"},
            {"type":"run","program":"git","args":["add","fixed.txt"]},
            {"type":"run","program":"git","args":[
                "-c","user.name=crewdeck-test",
                "-c","user.email=test@example.invalid",
                "commit","-m","Add fixed.txt"
            ]},
            {"type":"update","update":{
                "sessionUpdate":"agent_message_chunk",
                "content":{"type":"text","text":"committed fixed.txt"}
            }}
        ],
        "response":{"stopReason":"end_turn","usage":null}
    })
}

fn option_ids(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn prompts(fixture: &Fixture) -> Vec<String> {
    received_prompts(&read_log_lines(&fixture.assistant_log))
}

fn settle_results(fixture: &Fixture) -> Vec<Value> {
    mcp_results(&read_log_lines(&fixture.assistant_log), "settle_task")
        .into_iter()
        .map(|line| line["result"]["structuredContent"].clone())
        .collect()
}

#[tokio::test]
async fn passing_checks_run_before_the_merge_card_and_are_shown_on_it() {
    let fixture = fixture_with(
        &["git --version", "git cat-file -e HEAD:hello.txt"],
        &[create_spawn_turn(), settle_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let card = running.card(MERGE).await;

    assert_eq!(
        running.history(),
        [
            "started git --version, git cat-file -e HEAD:hello.txt",
            "ended []"
        ]
    );
    for command in ["git --version", "git cat-file -e HEAD:hello.txt"] {
        let shown = format!("<code>{command}</code> passed in ");
        assert!(card.body_html.contains(&shown), "{}", card.body_html);
    }
    wait_until(
        || settle_results(&running.fixture).len() == 2,
        "the second answer",
    )
    .await;
    let results = settle_results(&running.fixture);
    assert_eq!(results[0]["waitingFor"], "checks");
    assert_eq!(results[0]["started"], true);
    assert_eq!(results[1]["waitingFor"], "localMerge");

    answer(&running.fixture, &card, "land").await;
    wait_until(
        || task(&running.fixture, running.task.id).state == TaskState::Done,
        "the task to finish",
    )
    .await;
    assert!(running.repo().join("hello.txt").exists());
    running.stop().await;
}

#[tokio::test]
async fn the_crewmate_gets_the_output_of_a_failed_check_and_the_fix_can_land() {
    let fixture = fixture_with(
        &[NEEDS_FIX],
        &[
            create_spawn_turn(),
            settle_turn(),
            steer_turn(),
            settle_turn(),
            settle_turn(),
        ],
        &[crew_commit_turn(), fix_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let card = running.card(MERGE).await;

    let failed = cards(&running.fixture, running.task.id)
        .into_iter()
        .find(|card| card.title == FAILED)
        .expect("failed card");
    assert_eq!(option_ids(&failed), [CHECK_AGAIN_OPTION, "discard"]);
    assert!(
        failed.body_html.contains("</code> failed in ")
            && failed.body_html.contains("fixed.txt&#39; does not exist")
            || failed.body_html.contains("fixed.txt' does not exist"),
        "{}",
        failed.body_html
    );
    assert!(matches!(
        failed.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: Some(_),
            ..
        }
    ));
    let told = prompts(&running.fixture)
        .into_iter()
        .find(|prompt| prompt.contains("Not every required check passed"))
        .expect("the assistant gets the output");
    assert!(
        told.contains(NEEDS_FIX) && told.contains("does not exist"),
        "{told}"
    );
    assert_eq!(
        running.history(),
        [
            format!("started {NEEDS_FIX}"),
            format!("ended [{NEEDS_FIX}]"),
            format!("started {NEEDS_FIX}"),
            "ended []".to_owned()
        ]
    );

    answer(&running.fixture, &card, "land").await;
    wait_until(
        || running.repo().join("fixed.txt").exists(),
        "the fixed work to land",
    )
    .await;
    running.stop().await;
}

#[tokio::test]
async fn check_again_runs_the_failed_check_once_more() {
    let fixture = fixture_with(
        &["git --version", NEEDS_REF],
        &[
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            settle_turn(),
        ],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let failed = running.card(FAILED).await;
    assert_eq!(
        task(&running.fixture, running.task.id).state,
        TaskState::Waiting
    );

    answer(&running.fixture, &failed, CHECK_AGAIN_OPTION).await;
    let ended_twice = || {
        running
            .history()
            .iter()
            .filter(|line| line.starts_with("ended"))
            .count()
            == 2
    };
    wait_until(ended_twice, "the second round").await;
    let failed = running.card(FAILED).await;

    run_git(&running.repo(), &["branch", "ready"]);
    answer(&running.fixture, &failed, CHECK_AGAIN_OPTION).await;
    wait_until(
        || {
            running
                .history()
                .last()
                .is_some_and(|line| line == "ended []")
        },
        "the third round",
    )
    .await;
    let rounds = running.history();
    assert_eq!(rounds[0], format!("started git --version, {NEEDS_REF}"));
    assert_eq!(rounds[2], format!("started {NEEDS_REF}"));
    assert_eq!(rounds[4], format!("started {NEEDS_REF}"));
    running.stop().await;
}

#[tokio::test]
async fn work_with_a_failed_check_can_be_discarded() {
    let fixture = fixture_with(
        &[NEEDS_REF],
        &[create_spawn_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let failed = running.card(FAILED).await;
    answer(&running.fixture, &failed, "discard").await;
    wait_until(
        || task(&running.fixture, running.task.id).state == TaskState::Done,
        "the task to finish",
    )
    .await;
    assert!(!running.repo().join("hello.txt").exists());
    running.stop().await;
}

#[tokio::test]
async fn deleting_the_failed_check_lets_the_work_land() {
    let fixture = fixture_with(
        &[NEEDS_REF],
        &[
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            settle_turn(),
        ],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    running.card(FAILED).await;
    running.fixture.wait_for_assistant_empty().await;
    let check = running
        .fixture
        .read(crewdeck_store::Reader::project_checks)
        .remove(0);
    running
        .fixture
        .store
        .writer()
        .delete_project_check(check.id)
        .await
        .expect("delete check");
    let card = running.card(MERGE).await;
    assert!(!card.body_html.contains("Required checks"));
    let open = running
        .fixture
        .read(|reader| reader.open_decisions(running.task.id));
    assert_eq!(open.len(), 1, "{open:?}");
    running.stop().await;
}

#[tokio::test]
async fn land_is_refused_when_a_newer_required_check_has_not_run() {
    let fixture = fixture_with(
        &[],
        &[create_spawn_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let card = running.card(MERGE).await;
    add_check(&running.fixture, NEEDS_REF).await;
    answer(&running.fixture, &card, "land").await;
    let refused = || {
        events(&running.fixture, running.task.id)
            .into_iter()
            .find_map(|event| match event.kind {
                TaskEventKind::LocalMergeRefused { reason, .. } => Some(reason),
                _ => None,
            })
    };
    wait_until(|| refused().is_some(), "the refusal").await;
    let reason = refused().expect("reason");
    assert!(
        reason.contains(NEEDS_REF) && reason.contains("has not run"),
        "{reason}"
    );
    assert!(!running.repo().join("hello.txt").exists());
    running.stop().await;
}

#[tokio::test]
async fn a_program_that_is_missing_holds_the_work_back_and_says_so() {
    let fixture = fixture_with(
        &["crewdeck-no-such-program --all"],
        &[create_spawn_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let failed = running.card(FAILED).await;
    assert!(
        failed.body_html.contains("could not start") && failed.body_html.contains("was not found"),
        "{}",
        failed.body_html
    );
    running.stop().await;
}

#[tokio::test]
async fn a_check_that_runs_when_crewdeck_stops_starts_again() {
    let hang = format!("\"{}\" hang", fake_program_path().display());
    let fixture = fixture_with(
        &[&hang],
        &[create_spawn_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let Running {
        fixture,
        assistant,
        crew,
        task,
    } = Running::start(fixture).await;
    let folder = fixture
        .dir
        .path()
        .join("worktrees")
        .join("checks")
        .join(fixture.project.id.to_string());
    wait_until(|| folder.join("hello.txt").exists(), "the check folder").await;
    tokio::time::timeout(Duration::from_secs(20), assistant.shutdown())
        .await
        .expect("a running check does not hold up the end")
        .expect("shutdown");
    crew.shutdown().await;
    let waiting = fixture
        .read(crewdeck_store::Reader::next_waiting_check)
        .expect("the check still waits");
    assert_eq!(waiting.command, hang.parse().expect("command"));
    assert_eq!(
        history(&fixture, task.id),
        [format!("started {}", waiting.command)]
    );
}

#[tokio::test]
async fn a_failed_check_keeps_the_branch_off_the_code_host() {
    let mut fixture = fixture_with(
        &[NEEDS_FIX],
        &[
            create_spawn_turn(),
            settle_turn(),
            steer_turn(),
            settle_turn(),
            settle_turn(),
        ],
        &[immediate_turn()],
    )
    .await;
    let signal = fixture.dir.path().join("go-on");
    let mut fix = fix_turn();
    fix["steps"]
        .as_array_mut()
        .expect("steps")
        .insert(0, json!({"type":"waitForFile","path":signal}));
    fixture.replace_crew_script(&crate::support::base_script(
        "crew-session",
        &json!([crew_commit_turn(), fix, immediate_turn()]),
    ));
    let gh = FakeGh::install(fixture.dir.path(), &fixture.dir.path().join("repo"));
    fixture.gh_search_path = Some(gh.search_path.clone());
    fixture
        .store
        .writer()
        .set_project_finish_mode(fixture.project.id, FinishMode::PullRequest)
        .await
        .expect("finish mode");
    let running = Running::start(fixture).await;
    running.card(FAILED).await;
    let origin = running.fixture.dir.path().join("origin.git");
    let branch = format!("refs/heads/{}", Git::branch_name(running.task.id));
    assert_eq!(gh.commands("create"), 0);
    assert!(!ref_exists(&origin, &branch));

    std::fs::write(&signal, "").expect("signal");
    let card = running.card(MERGE).await;
    assert_eq!(gh.commands("create"), 1);
    assert_eq!(
        git_output(&origin, &["rev-parse", &branch]),
        git_output(
            &running.repo(),
            &[
                "rev-parse",
                &format!("refs/heads/{}", Git::local_branch_name(running.task.id))
            ]
        )
    );
    assert!(
        card.body_html
            .contains(&format!("<code>{NEEDS_FIX}</code> passed in ")),
        "{}",
        card.body_html
    );

    add_check(&running.fixture, NEEDS_REF).await;
    answer(&running.fixture, &card, "merge").await;
    wait_until(
        || {
            cards(&running.fixture, running.task.id)
                .iter()
                .any(|card| card.title.starts_with("Not merged"))
        },
        "the refusal",
    )
    .await;
    assert_eq!(gh.commands("merge"), 0);
    let held = running.card("Not ready to merge: Add hello.txt").await;
    assert!(held.offers(CHECK_AGAIN_OPTION));
    answer(&running.fixture, &held, CHECK_AGAIN_OPTION).await;
    wait_until(
        || {
            running
                .fixture
                .read(|reader| reader.open_decisions(running.task.id))
                .iter()
                .any(|card| card.body_html.contains("did not pass for commit"))
        },
        "the failed check on the pull request card",
    )
    .await;
    run_git(&running.repo(), &["branch", "ready"]);
    let held = running.card("Not ready to merge: Add hello.txt").await;
    answer(&running.fixture, &held, CHECK_AGAIN_OPTION).await;
    let card = running.card(MERGE).await;
    answer(&running.fixture, &card, "merge").await;
    wait_until(
        || task(&running.fixture, running.task.id).state == TaskState::Done,
        "the merge",
    )
    .await;
    running.stop().await;
}

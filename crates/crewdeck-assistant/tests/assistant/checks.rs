use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::Git;
use crewdeck_types::{
    CHECK_AGAIN_OPTION, Card, CardShape, CareLevel, FinishMode, Task, TaskEventKind, TaskId,
    TaskState,
};
use serde_json::{Value, json};

use crate::finish::{
    answer, cards, create_spawn_turn, crew_commit_turn, events, quick_fixture, ref_exists, run_git,
    settle_turn, task, wait_until,
};
use crate::review::{install_crew_script, reviewer_turn};
use crate::support::{
    FakeGh, Fixture, fake_program_path, git_output, immediate_turn, mcp_results, read_log_lines,
    received_prompts,
};

const FAILED: &str = "A required check failed: Add hello.txt";
const MERGE: &str = "Merge \"Add hello.txt\"?";
const CLOSED: &str = "Closed without merging: Add hello.txt";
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

    fn worktree(&self) -> PathBuf {
        let worktrees = self.fixture.dir.path().join("worktrees");
        worktrees.join(self.task.id.to_string())
    }

    async fn wait_for_check_folder(&self) {
        let checks = self.fixture.dir.path().join("worktrees").join("checks");
        let folder = checks.join(self.fixture.project.id.to_string());
        wait_until(|| folder.join("hello.txt").exists(), "the check folder").await;
    }

    fn open_cards(&self) -> Vec<Card> {
        self.fixture
            .read(|reader| reader.open_decisions(self.task.id))
    }

    fn history(&self) -> Vec<String> {
        history(&self.fixture, self.task.id)
    }

    async fn stop(self) {
        self.fixture.stop(self.assistant, self.crew).await;
    }
}

fn hanging_check() -> String {
    format!("\"{}\" hang", fake_program_path().display())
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
    let (time, output) = failed
        .body_html
        .split_once(&format!("<code>{NEEDS_FIX}</code> failed in "))
        .and_then(|(_, rest)| rest.split_once("<pre>"))
        .expect("the failed command with its result, time and output");
    assert!(
        time.ends_with(" s") && time.contains(|ch: char| ch.is_ascii_digit()),
        "{time}"
    );
    assert!(output.contains("fixed.txt' does not exist"), "{output}");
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
    delete_first_check(&running.fixture).await;
    let card = running.card(MERGE).await;
    assert!(!card.body_html.contains("Required checks"));
    let open = running
        .fixture
        .read(|reader| reader.open_decisions(running.task.id));
    assert_eq!(open.len(), 1, "{open:?}");
    running.stop().await;
}

async fn delete_first_check(fixture: &Fixture) {
    let check = fixture
        .read(crewdeck_store::Reader::project_checks)
        .remove(0);
    fixture
        .store
        .writer()
        .delete_project_check(check.id)
        .await
        .expect("delete check");
}

#[tokio::test]
async fn deleting_a_running_check_lets_the_work_go_on() {
    let hang = hanging_check();
    let fixture = fixture_with(
        &[&hang],
        &[create_spawn_turn(), settle_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    running.wait_for_check_folder().await;
    running.fixture.wait_for_assistant_empty().await;
    assert!(cards(&running.fixture, running.task.id).is_empty());

    delete_first_check(&running.fixture).await;
    running.card(MERGE).await;
    running.stop().await;
}

#[tokio::test]
async fn an_older_card_offers_no_land_beside_a_failed_check() {
    let needs_hello = "git cat-file -e HEAD:hello.txt";
    let fixture = fixture_with(
        &[needs_hello],
        &[
            create_spawn_turn(),
            settle_turn(),
            settle_turn(),
            settle_turn(),
        ],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    let older = running.card(MERGE).await;
    running.fixture.wait_for_assistant_empty().await;
    let worktree = running.worktree();
    run_git(&worktree, &["rm", "-q", "hello.txt"]);
    commit(&worktree, &["-m", "Remove hello.txt"]);
    running.fixture.post_user("settle it again").await;

    let failed = running.card(FAILED).await;
    assert_ne!(failed.id, older.id);
    assert_eq!(running.open_cards(), [failed]);
    running.stop().await;
}

#[tokio::test]
async fn no_card_offers_land_while_the_checks_run() {
    for has_newer_commit in [true, false] {
        let fixture = fixture_with(
            &[],
            &[
                create_spawn_turn(),
                settle_turn(),
                settle_turn(),
                settle_turn(),
            ],
            &[crew_commit_turn()],
        )
        .await;
        let running = Running::start(fixture).await;
        let older = running.card(MERGE).await;
        running.fixture.wait_for_assistant_empty().await;
        if has_newer_commit {
            commit(
                &running.worktree(),
                &["--allow-empty", "-m", "One more change"],
            );
        }
        add_check(&running.fixture, &hanging_check()).await;
        running.fixture.post_user("settle it again").await;
        running.wait_for_check_folder().await;
        running.fixture.wait_for_assistant_empty().await;
        assert_eq!(running.open_cards(), []);

        delete_first_check(&running.fixture).await;
        assert_ne!(running.card(MERGE).await.id, older.id);
        running.stop().await;
    }
}

#[tokio::test]
async fn a_commit_made_while_the_checks_run_is_checked_next() {
    let fixture = fixture_with(
        &[&hanging_check(), "git --version"],
        &[create_spawn_turn(), settle_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    running.wait_for_check_folder().await;
    running.fixture.wait_for_assistant_empty().await;
    let newer = commit(
        &running.worktree(),
        &["--allow-empty", "-m", "One more change"],
    );

    delete_first_check(&running.fixture).await;
    let card = running.card(MERGE).await;
    let checked = events(&running.fixture, running.task.id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::ChecksEnded { head, .. } => Some(head),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(checked.len(), 2, "{checked:?}");
    assert_eq!(checked[1], newer);
    answer(&running.fixture, &card, "land").await;
    wait_until(
        || git_output(&running.repo(), &["rev-parse", "main"]) == newer,
        "the newer commit to land",
    )
    .await;
    running.stop().await;
}

#[tokio::test]
async fn work_merged_by_hand_while_its_checks_run_still_finishes() {
    let fixture = fixture_with(
        &[&hanging_check()],
        &[create_spawn_turn(), settle_turn(), settle_turn()],
        &[crew_commit_turn()],
    )
    .await;
    let running = Running::start(fixture).await;
    running.wait_for_check_folder().await;
    running.fixture.wait_for_assistant_empty().await;
    let branch = Git::local_branch_name(running.task.id);
    run_git(&running.repo(), &["merge", "-q", "--ff-only", &branch]);

    delete_first_check(&running.fixture).await;
    wait_until(
        || task(&running.fixture, running.task.id).state == TaskState::Done,
        "the task to finish",
    )
    .await;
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
    let hang = hanging_check();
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

async fn use_pull_requests(fixture: &mut Fixture) -> FakeGh {
    let gh = FakeGh::install(fixture.dir.path(), &fixture.dir.path().join("repo"));
    fixture.gh_search_path = Some(gh.search_path.clone());
    fixture
        .store
        .writer()
        .set_project_finish_mode(fixture.project.id, FinishMode::PullRequest)
        .await
        .expect("finish mode");
    gh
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
    let gh = use_pull_requests(&mut fixture).await;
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

fn commit(dir: &Path, args: &[&str]) -> String {
    let mut commit = vec![
        "-c",
        "user.name=crewdeck-test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-q",
    ];
    commit.extend_from_slice(args);
    run_git(dir, &commit);
    git_output(dir, &["rev-parse", "HEAD"])
}

fn move_target_on_origin(fixture: &Fixture) -> String {
    let dir = fixture.dir.path();
    let other = dir.join("other-computer");
    run_git(
        dir,
        &["clone", "-q", "-b", "main", "origin.git", "other-computer"],
    );
    let moved = commit(&other, &["--allow-empty", "-m", "other work"]);
    run_git(&other, &["push", "-q", "origin", "main"]);
    moved
}

struct OpenPullRequest {
    running: Running,
    gh: FakeGh,
    card: Card,
}

impl OpenPullRequest {
    async fn start(check: &str, later_turns: &[Value], poll: Option<Duration>) -> Self {
        let mut turns = vec![create_spawn_turn(), settle_turn(), settle_turn()];
        turns.extend_from_slice(later_turns);
        let mut fixture = fixture_with(&[check], &turns, &[crew_commit_turn()]).await;
        let gh = use_pull_requests(&mut fixture).await;
        if let Some(poll) = poll {
            fixture.pull_request_poll = poll;
        }
        let running = Running::start(fixture).await;
        let card = running.card(MERGE).await;
        running.fixture.wait_for_assistant_empty().await;
        Self { running, gh, card }
    }

    fn origin(&self) -> PathBuf {
        self.running.fixture.dir.path().join("origin.git")
    }

    fn pushed_head(&self) -> String {
        let branch = format!("refs/heads/{}", Git::branch_name(self.running.task.id));
        git_output(&self.origin(), &["rev-parse", &branch])
    }

    fn checked_targets(&self) -> Vec<String> {
        events(&self.running.fixture, self.running.task.id)
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::ChecksEnded { base_head, .. } => Some(base_head),
                _ => None,
            })
            .collect()
    }

    async fn wait_for_newer_merge_card(&self) -> Card {
        let found = || {
            self.running
                .fixture
                .read(|reader| reader.open_decisions(self.running.task.id))
                .into_iter()
                .find(|card| card.title == MERGE && card.id != self.card.id)
        };
        wait_until(|| found().is_some(), "a newer merge card").await;
        found().expect("card")
    }
}

#[tokio::test]
async fn a_moved_target_refuses_the_merge_and_runs_the_checks_again() {
    let open = OpenPullRequest::start("git --version", &[], None).await;
    let first = open.checked_targets();
    let moved = move_target_on_origin(&open.running.fixture);
    answer(&open.running.fixture, &open.card, "merge").await;

    let card = open.wait_for_newer_merge_card().await;
    assert_eq!(open.gh.commands("merge"), 0);
    assert_eq!(open.checked_targets(), [first[0].clone(), moved]);
    let refusal = cards(&open.running.fixture, open.running.task.id)
        .into_iter()
        .find(|card| card.title.starts_with("Not merged"))
        .expect("the refusal");
    assert!(
        refusal.body_html.contains("git --version") && refusal.body_html.contains("has not run"),
        "{}",
        refusal.body_html
    );

    answer(&open.running.fixture, &card, "merge").await;
    wait_until(
        || task(&open.running.fixture, open.running.task.id).state == TaskState::Done,
        "the merge",
    )
    .await;
    assert_eq!(open.gh.commands("merge"), 1);
    open.running.stop().await;
}

#[tokio::test]
async fn the_reviewer_of_a_pull_request_is_told_which_checks_passed() {
    let mut fixture = fixture_with(
        &["git --version"],
        &[
            create_spawn_turn(),
            settle_turn(),
            settle_turn(),
            settle_turn(),
        ],
        &[],
    )
    .await;
    use_pull_requests(&mut fixture).await;
    move_target_on_origin(&fixture);
    install_crew_script(
        &fixture,
        &json!([crew_commit_turn(), immediate_turn()]),
        "opus",
        &json!([reviewer_turn("looksGood", "no problems", &json!([]))]),
        &["swe-2-1-medium", "opus"],
    );
    let writer = fixture.store.writer();
    writer
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    let running = Running::start(fixture).await;
    running.card(MERGE).await;
    let told = received_prompts(&read_log_lines(&running.fixture.crew_log));
    assert!(
        told.iter()
            .any(|prompt| prompt.contains("- `git --version` passed in")),
        "{told:?}"
    );
    running.stop().await;
}

#[tokio::test]
async fn a_moved_target_is_checked_again_without_a_press() {
    let poll = Some(Duration::from_millis(100));
    let open = OpenPullRequest::start("git --version", &[], poll).await;
    let moved = move_target_on_origin(&open.running.fixture);
    open.wait_for_newer_merge_card().await;
    assert_eq!(open.checked_targets().last(), Some(&moved));
    assert_eq!(open.gh.commands("merge"), 0);
    open.running.stop().await;
}

#[tokio::test]
async fn deleting_the_failed_check_pushes_the_newer_commit_of_a_pull_request() {
    let needs_hello = "git cat-file -e HEAD:hello.txt";
    let open = OpenPullRequest::start(
        needs_hello,
        &[settle_turn(), immediate_turn(), settle_turn()],
        None,
    )
    .await;
    let worktree = open.running.worktree();
    run_git(&worktree, &["rm", "-q", "hello.txt"]);
    let newer = commit(&worktree, &["-m", "Remove hello.txt"]);
    open.running.fixture.post_user("settle it again").await;
    wait_until(
        || open.running.history().last() == Some(&format!("ended [{needs_hello}]")),
        "the failed check",
    )
    .await;
    open.running.fixture.wait_for_assistant_empty().await;
    assert_ne!(open.pushed_head(), newer);

    delete_first_check(&open.running.fixture).await;
    wait_until(|| open.pushed_head() == newer, "the newer commit on origin").await;
    open.running.stop().await;
}

#[tokio::test]
async fn check_again_goes_on_with_a_passed_commit_that_is_not_pushed() {
    let open = OpenPullRequest::start(
        "git --version",
        &[settle_turn(), immediate_turn(), settle_turn()],
        None,
    )
    .await;
    let newer = commit(
        &open.running.worktree(),
        &["--allow-empty", "-m", "More work"],
    );
    open.running.fixture.post_user("settle it again").await;
    let held = open.running.card("Not ready to merge: Add hello.txt").await;
    open.running.fixture.wait_for_assistant_empty().await;
    assert!(held.body_html.contains("passed in"), "{}", held.body_html);
    assert_ne!(open.pushed_head(), newer);

    answer(&open.running.fixture, &held, CHECK_AGAIN_OPTION).await;
    wait_until(|| open.pushed_head() == newer, "the newer commit on origin").await;
    open.running.stop().await;
}

fn started_rounds(open: &OpenPullRequest) -> usize {
    let started = |entry: &&String| entry.starts_with("started");
    open.running.history().iter().filter(started).count()
}

#[tokio::test]
async fn settling_a_merged_pull_request_finishes_without_new_checks() {
    let turns = [settle_turn(), immediate_turn()];
    let open = OpenPullRequest::start("git --version", &turns, None).await;
    let rounds = started_rounds(&open);
    open.gh.set_pr("state", Value::from("MERGED"));
    run_git(&open.origin(), &["update-ref", "-d", "refs/heads/main"]);

    open.running.fixture.post_user("settle it again").await;
    wait_until(
        || task(&open.running.fixture, open.running.task.id).state == TaskState::Done,
        "the finished task",
    )
    .await;
    assert_eq!(started_rounds(&open), rounds);
    open.running.stop().await;
}

#[tokio::test]
async fn a_closed_pull_request_is_held_without_new_checks_until_it_is_reopened() {
    let turns = [settle_turn(), immediate_turn()];
    let open = OpenPullRequest::start("git --version", &turns, None).await;
    let rounds = started_rounds(&open);
    open.gh.set_pr("state", Value::from("CLOSED"));
    let moved = move_target_on_origin(&open.running.fixture);

    open.running.fixture.post_user("settle it again").await;
    let closed = open.running.card(CLOSED).await;
    open.running.fixture.wait_for_assistant_empty().await;
    let settled = settle_results(&open.running.fixture);
    let last = settled.last().expect("settle result");
    assert!(last["pullRequestEnded"].is_string(), "{last}");
    assert_eq!(started_rounds(&open), rounds);

    answer(&open.running.fixture, &closed, CHECK_AGAIN_OPTION).await;
    let still_closed = open.running.card(CLOSED).await;
    open.running.fixture.wait_for_assistant_empty().await;
    assert_ne!(still_closed.id, closed.id);
    assert_eq!(started_rounds(&open), rounds);

    open.gh.set_pr("state", Value::from("OPEN"));
    answer(&open.running.fixture, &still_closed, CHECK_AGAIN_OPTION).await;
    open.wait_for_newer_merge_card().await;
    assert_eq!(open.checked_targets().last(), Some(&moved));
    open.running.stop().await;
}

#[tokio::test]
async fn ended_checks_of_a_closed_pull_request_start_no_new_checks() {
    let turns = [settle_turn(), immediate_turn()];
    let needs_hello = "git cat-file -e HEAD:hello.txt";
    let open = OpenPullRequest::start(needs_hello, &turns, None).await;
    let worktree = open.running.worktree();
    run_git(&worktree, &["rm", "-q", "hello.txt"]);
    commit(&worktree, &["-m", "Remove hello.txt"]);
    open.running.fixture.post_user("settle it again").await;
    wait_until(
        || open.running.history().last() == Some(&format!("ended [{needs_hello}]")),
        "the failed check",
    )
    .await;
    open.running.fixture.wait_for_assistant_empty().await;
    let rounds = started_rounds(&open);

    add_check(&open.running.fixture, "git --version").await;
    open.gh.set_pr("state", Value::from("CLOSED"));
    move_target_on_origin(&open.running.fixture);
    delete_first_check(&open.running.fixture).await;
    open.running.card(CLOSED).await;
    open.running.fixture.wait_for_assistant_empty().await;
    assert_eq!(started_rounds(&open), rounds);
    open.running.stop().await;
}

#[tokio::test]
async fn an_open_pull_request_is_checked_again_when_the_local_target_has_the_work() {
    let poll = Some(Duration::from_millis(100));
    let open = OpenPullRequest::start("git --version", &[], poll).await;
    let branch = Git::local_branch_name(open.running.task.id);
    run_git(&open.running.repo(), &["merge", "-q", "--ff-only", &branch]);
    let moved = move_target_on_origin(&open.running.fixture);

    let card = open.wait_for_newer_merge_card().await;
    assert_eq!(open.checked_targets().last(), Some(&moved));
    answer(&open.running.fixture, &card, "merge").await;
    wait_until(
        || task(&open.running.fixture, open.running.task.id).state == TaskState::Done,
        "the merge",
    )
    .await;
    assert_eq!(open.gh.commands("merge"), 1);
    open.running.stop().await;
}

#[tokio::test]
async fn a_pull_request_card_names_a_missing_local_target() {
    let poll = Some(Duration::from_millis(100));
    let open = OpenPullRequest::start("git --version", &[], poll).await;
    let repo = open.running.repo();
    run_git(&repo, &["checkout", "-q", "--detach"]);
    run_git(&repo, &["branch", "-q", "-D", "main"]);
    let moved = move_target_on_origin(&open.running.fixture);

    let held = open.running.card("Not ready to merge: Add hello.txt").await;
    assert!(
        held.body_html.contains("base branch `main` was not found"),
        "{}",
        held.body_html
    );
    run_git(&repo, &["branch", "main"]);
    open.wait_for_newer_merge_card().await;
    assert_eq!(open.checked_targets().last(), Some(&moved));
    open.running.stop().await;
}

#[tokio::test]
async fn a_project_without_checks_settles_a_pull_request_when_origin_cannot_be_read() {
    let turns = [create_spawn_turn(), settle_turn(), settle_turn()];
    let mut fixture = fixture_with(&[], &turns, &[crew_commit_turn()]).await;
    let gh = use_pull_requests(&mut fixture).await;
    fixture.pull_request_poll = Duration::from_millis(100);
    let running = Running::start(fixture).await;
    running.card(MERGE).await;
    running.fixture.wait_for_assistant_empty().await;
    gh.set_pr("isDraft", Value::from(true));
    let held = running.card("Not ready to merge: Add hello.txt").await;
    let missing = running.fixture.dir.path().join("missing.git");
    let missing = missing.to_string_lossy();
    run_git(&running.repo(), &["remote", "set-url", "origin", &missing]);

    running.fixture.post_user("settle it again").await;
    wait_until(|| settle_results(&running.fixture).len() == 2, "the settle").await;
    let settled = settle_results(&running.fixture).remove(1);
    assert_eq!(
        settled["pullRequestCard"]["id"],
        json!(held.id),
        "{settled}"
    );
    running.stop().await;
}

#[tokio::test]
async fn a_project_without_checks_reviews_newer_work_when_the_code_host_cannot_be_read() {
    let turns = [create_spawn_turn(), settle_turn(), settle_turn()];
    let mut fixture = fixture_with(&[], &turns, &[]).await;
    let gh = use_pull_requests(&mut fixture).await;
    install_crew_script(
        &fixture,
        &json!([crew_commit_turn(), immediate_turn()]),
        "opus",
        &json!([reviewer_turn("looksGood", "no problems", &json!([]))]),
        &["swe-2-1-medium", "opus"],
    );
    let running = Running::start(fixture).await;
    running.card(MERGE).await;
    running.fixture.wait_for_assistant_empty().await;
    let writer = running.fixture.store.writer();
    writer
        .set_project_care(running.fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    let more_work = ["--allow-empty", "-m", "More work"];
    let newer = commit(&running.worktree(), &more_work);
    gh.set(
        "fail",
        json!({ "pr view": "error connecting to api.github.com" }),
    );

    running.fixture.post_user("settle it again").await;
    wait_until(|| settle_results(&running.fixture).len() == 2, "the settle").await;
    let settled = settle_results(&running.fixture).remove(1);
    assert_eq!(settled["waitingFor"], "review", "{settled}");
    assert_eq!(settled["review"]["head"], json!(newer), "{settled}");
    running.stop().await;
}

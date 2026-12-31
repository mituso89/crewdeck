use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_types::{
    AgentKind, CHECK_AGAIN_OPTION, Card, CardShape, CareLevel, FinishMode, OPEN_FOR_TESTER_OPTION,
    SecondTarget, TESTER_CONFIRMED_OPTION, TESTER_PROBLEM_OPTION, Task, TaskEventKind,
    TaskPullRequest, TaskPullRequestState, TaskState, WITHOUT_TESTER_OPTION,
};
use serde_json::{Value, json};

use crate::finish::{
    answer, answer_with_note, cards, create_spawn_turn, crew_commit_turn, events, quick_fixture,
    ref_exists, run_git, settle_turn, task,
};
use crate::pull_request::work_in_cloud;
use crate::review::{claude_review_script, reviewer_turn};
use crate::support::{
    FakeGh, Fixture, git_output, immediate_turn, mcp_results, read_log_lines, received_prompts,
};

const SECOND: &str = "test/integration";
const INTO_SECOND: &str = "Merge \"Add hello.txt\" into test/integration?";
const INTO_FIRST: &str = "Merge \"Add hello.txt\"?";
const WITH_TESTER: &str = "With the tester: Add hello.txt";
const NOT_TESTED: &str = "No tester has this work: Add hello.txt";
const FAILED: &str = "A required check failed: Add hello.txt";
const FIRST_URL: &str = "https://github.com/acme/demo/pull/1";
const SECOND_URL: &str = "https://github.com/acme/demo/pull/2";
const THIRD_URL: &str = "https://github.com/acme/demo/pull/3";

struct Running {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    gh: FakeGh,
    task: Task,
}

async fn fixture_with(settles: usize, later: &[Value], crew_turns: &[Value]) -> (Fixture, FakeGh) {
    let mut turns = vec![create_spawn_turn()];
    turns.extend((0..settles).map(|_| settle_turn()));
    turns.extend_from_slice(later);
    turns.extend((0..4).map(|_| immediate_turn()));
    let mut crew = vec![crew_commit_turn()];
    crew.extend_from_slice(crew_turns);
    crew.extend((0..3).map(|_| immediate_turn()));
    let mut fixture = quick_fixture(&json!(turns), &json!(crew)).await;
    let repo = fixture.dir.path().join("repo");
    let gh = FakeGh::install(fixture.dir.path(), &repo);
    run_git(&repo, &["push", "-q", "origin", "main:test/integration"]);
    gh.set("squashesOnRemote", json!(true));
    fixture.gh_search_path = Some(gh.search_path.clone());
    let writer = fixture.store.writer();
    writer
        .set_project_finish_mode(fixture.project.id, FinishMode::PullRequest)
        .await
        .expect("finish mode");
    writer
        .set_second_target(SecondTarget {
            project_id: fixture.project.id,
            branch: SECOND.to_owned(),
            first_draft: true,
            first_label: Some("bug".to_owned()),
            first_assignee: None,
        })
        .await
        .expect("second target");
    (fixture, gh)
}

async fn add_check(fixture: &Fixture, command: &str) {
    let command = command.parse().expect("command");
    fixture
        .store
        .writer()
        .add_project_check(fixture.project.id, command, 30)
        .await
        .expect("add check");
}

fn commit_on(folder: &Path, branch: &str, file: &str, text: &str) -> String {
    run_git(folder, &["switch", "-q", branch]);
    std::fs::write(folder.join(file), text).expect("write");
    run_git(folder, &["add", file]);
    run_git(
        folder,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            file,
        ],
    );
    run_git(folder, &["push", "-q", "origin", branch]);
    git_output(folder, &["rev-parse", "HEAD"])
}

fn other_computer(fixture: &Fixture) -> PathBuf {
    let dir = fixture.dir.path();
    let other = dir.join("other-computer");
    run_git(dir, &["clone", "-q", "origin.git", "other-computer"]);
    other
}

impl Running {
    async fn start((fixture, gh): (Fixture, FakeGh)) -> Self {
        let (assistant, crew) = fixture.start().await;
        fixture.post_user("add hello.txt").await;
        fixture
            .wait_through_steps(|| !fixture.tasks().is_empty(), "the task")
            .await;
        let task = fixture.tasks().remove(0);
        Self {
            fixture,
            assistant,
            crew,
            gh,
            task,
        }
    }

    async fn wait_until(&self, check: impl FnMut() -> bool, what: &str) {
        self.fixture.wait_through_steps(check, what).await;
    }

    fn open(&self) -> Vec<Card> {
        self.fixture
            .read(|reader| reader.open_decisions(self.task.id))
    }

    async fn card(&self, title: &str) -> Card {
        let found = || self.open().into_iter().find(|card| card.title == title);
        self.wait_until(|| found().is_some(), title).await;
        found().expect("card")
    }

    fn requests(&self) -> Vec<TaskPullRequest> {
        self.fixture
            .read(|reader| reader.task_pull_requests(self.task.id))
    }

    fn states(&self) -> Vec<(String, TaskPullRequestState)> {
        self.requests()
            .into_iter()
            .map(|request| (request.target, request.state))
            .collect()
    }

    fn pr(&self, index: usize) -> Value {
        self.gh.state()["prs"][index].clone()
    }

    fn set_pr(&self, index: usize, field: &str, value: Value) {
        let mut prs = self.gh.state()["prs"].clone();
        prs[index][field] = value;
        self.gh.set("prs", prs);
    }

    fn repo(&self) -> PathBuf {
        self.fixture.dir.path().join("repo")
    }

    fn worktrees(&self) -> PathBuf {
        self.fixture.dir.path().join("worktrees")
    }

    fn worktree(&self) -> PathBuf {
        self.worktrees().join(self.task.id.to_string())
    }

    fn settle_results(&self) -> Vec<String> {
        mcp_results(&read_log_lines(&self.fixture.assistant_log), "settle_task")
            .into_iter()
            .map(|line| line["result"].to_string())
            .collect()
    }

    async fn settle_result(&self, text: &str) -> String {
        let found = || {
            self.settle_results()
                .into_iter()
                .find(|result| result.contains(text))
        };
        self.wait_until(|| found().is_some(), text).await;
        found().expect("result")
    }

    fn reviewed_heads(&self) -> Vec<String> {
        events(&self.fixture, self.task.id)
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::ReviewRequested { request, .. } => Some(request.head),
                _ => None,
            })
            .collect()
    }

    fn prompts(&self) -> Vec<String> {
        received_prompts(&read_log_lines(&self.fixture.assistant_log))
    }

    async fn wait_done(&self) {
        let done = || task(&self.fixture, self.task.id).state == TaskState::Done;
        self.wait_until(done, "the task to finish").await;
    }

    async fn stop(self) {
        self.fixture.stop(self.assistant, self.crew).await;
    }
}

fn steer_turn(text: &str) -> Value {
    json!({
        "steps":[{"type":"mcpCall","tool":"steer_crewmate","arguments":{
            "taskId":"{{created.task.id}}",
            "text":text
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
            ]}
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

#[tokio::test]
async fn the_second_target_is_merged_first_and_the_first_one_after_the_tester_confirmed() {
    let (fixture, gh) = fixture_with(3, &[], &[]).await;
    add_check(&fixture, "git --version").await;
    let running = Running::start((fixture, gh)).await;

    let card = running.card(INTO_SECOND).await;
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    assert!(card.body_html.contains(SECOND_URL), "{}", card.body_html);
    assert!(card.body_html.contains("passed in"), "{}", card.body_html);
    let ended = events(&running.fixture, running.task.id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::ChecksEnded { base, failed, .. } => Some((base, failed.len())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ended, [("main".to_owned(), 0), (SECOND.to_owned(), 0)]);
    assert_eq!(running.pr(0)["isDraft"], true);
    assert_eq!(running.pr(0)["label"], "bug");
    assert_eq!(running.pr(1)["baseRefName"], SECOND);
    assert_eq!(running.pr(1)["isDraft"], false);
    assert_eq!(running.gh.commands("merge"), 0);

    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    assert_eq!(
        option_ids(&tester),
        [TESTER_CONFIRMED_OPTION, TESTER_PROBLEM_OPTION]
    );
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    assert_eq!(running.gh.commands("merge"), 1);
    assert_eq!(running.pr(1)["state"], "MERGED");
    assert_eq!(running.pr(0)["state"], "OPEN");
    assert_eq!(running.pr(0)["isDraft"], true);
    assert!(running.worktree().exists());

    answer(&running.fixture, &tester, TESTER_CONFIRMED_OPTION).await;
    let first = running.card(INTO_FIRST).await;
    assert!(first.body_html.contains(FIRST_URL), "{}", first.body_html);
    assert_eq!(running.pr(0)["isDraft"], false);
    assert_eq!(
        running.gh.commands("merge"),
        1,
        "a confirmation merges nothing"
    );

    answer(&running.fixture, &first, "merge").await;
    running.wait_done().await;
    assert_eq!(running.gh.commands("merge"), 2);
    assert_eq!(
        running.states(),
        [
            ("main".to_owned(), TaskPullRequestState::Merged),
            (SECOND.to_owned(), TaskPullRequestState::Merged)
        ]
    );
    assert!(!running.worktree().exists());
    let left = git_output(&running.repo(), &["for-each-ref", "refs/crewdeck/second"]);
    assert_eq!(left, "");
    running.stop().await;
}

#[tokio::test]
async fn a_problem_goes_to_the_crewmate_and_the_fix_gets_a_new_pull_request() {
    let later = [steer_turn("the tester saw no greeting"), settle_turn()];
    let running = Running::start(fixture_with(1, &later, &[fix_turn()]).await).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;

    let note = Some("no greeting on the start page");
    answer_with_note(&running.fixture, &tester, TESTER_PROBLEM_OPTION, note).await;
    let card = running.card(INTO_SECOND).await;

    let prompts = running.prompts().join("\n");
    assert!(
        prompts.contains("The tester found a problem in this task's work"),
        "{prompts}"
    );
    assert!(
        prompts.contains("no greeting on the start page"),
        "{prompts}"
    );
    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    let own_branch = Git::second_branch_name(running.task.id);
    let third = running.pr(2);
    assert_eq!(third["baseRefName"], SECOND);
    assert_eq!(third["headRefName"], own_branch.as_str());
    let own = third["headRefOid"].as_str().expect("head").to_owned();
    let changed = git_output(
        &running.repo(),
        &["diff-tree", "-r", "--name-only", "--no-commit-id", &own],
    );
    assert_eq!(
        changed, "fixed.txt",
        "only what the tester does not have yet"
    );
    assert_eq!(running.pr(0)["isDraft"], true);

    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    answer(&running.fixture, &tester, TESTER_CONFIRMED_OPTION).await;
    let first = running.card(INTO_FIRST).await;
    answer(&running.fixture, &first, "merge").await;
    running.wait_done().await;
    assert_eq!(running.gh.commands("merge"), 3);
    running.stop().await;
}

async fn hears_about_the_problem(running: &Running, note: &str) {
    let told = || {
        running.prompts().iter().any(|prompt| {
            prompt.contains("The tester found a problem in this task's work")
                && prompt.contains(note)
        })
    };
    running
        .wait_until(told, "the assistant to hear about the problem")
        .await;
}

async fn report_a_problem(running: &Running, note: &str) -> Card {
    let tester = running.card(WITH_TESTER).await;
    answer_with_note(&running.fixture, &tester, TESTER_PROBLEM_OPTION, Some(note)).await;
    hears_about_the_problem(running, note).await;
    tester
}

#[tokio::test]
async fn a_wrong_report_asks_the_tester_again_without_a_code_change() {
    let later = [
        immediate_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        settle_turn(),
    ];
    let (mut fixture, gh) = fixture_with(1, &later, &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let running = Running::start((fixture, gh)).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    let reported = report_a_problem(&running, "no greeting on the start page").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(running.open().is_empty(), "{:?}", running.open());

    running.fixture.post_user("the report was wrong").await;
    let again = running.card(WITH_TESTER).await;
    assert_ne!(again.id, reported.id);
    assert_eq!(option_ids(&again), option_ids(&reported));
    for part in [
        "The tester reported a problem",
        "No code changed",
        SECOND_URL,
    ] {
        assert!(again.body_html.contains(part), "{}", again.body_html);
    }

    let shown = || {
        let results = running.settle_results();
        let with_card = |result: &&String| result.contains("testerCard");
        results.iter().filter(with_card).count()
    };
    running
        .wait_until(|| shown() == 1, "the card in the result")
        .await;
    running.fixture.post_user("offer it again").await;
    running
        .wait_until(|| shown() == 2, "the same card in the result")
        .await;
    let open = running.open().into_iter().map(|card| card.id);
    assert_eq!(open.collect::<Vec<_>>(), [again.id]);

    report_a_problem(&running, "now the greeting is too small").await;
    assert!(running.open().is_empty(), "{:?}", running.open());
    running.fixture.post_user("that is by design").await;
    let last = running.card(WITH_TESTER).await;
    answer(&running.fixture, &last, TESTER_CONFIRMED_OPTION).await;
    let first = running.card(INTO_FIRST).await;
    assert!(option_ids(&first).contains(&"merge"), "{}", first.body_html);
    assert_eq!(running.gh.commands("create"), 2);
    running.stop().await;
}

#[tokio::test]
async fn a_new_commit_takes_the_second_question_to_the_tester_away() {
    let later = [immediate_turn(), settle_turn(), settle_turn()];
    let running = Running::start(fixture_with(1, &later, &[]).await).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    report_a_problem(&running, "no greeting").await;
    running.fixture.post_user("the report was wrong").await;
    running.card(WITH_TESTER).await;

    commit_in(&running.worktree(), "hello again\n");
    running.fixture.post_user("there is a fix after all").await;
    let card = running.card(INTO_SECOND).await;
    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    running.stop().await;
}

#[tokio::test]
async fn a_problem_reported_during_a_settle_still_reaches_the_assistant() {
    let dir = tempfile::tempdir().expect("folder");
    let reported = dir.path().join("reported");
    let mut late_settle = settle_turn();
    let steps = late_settle["steps"].as_array_mut().expect("steps");
    steps.insert(0, json!({"type":"waitForFile","path":reported}));
    let (fixture, gh) = fixture_with(1, &[late_settle], &[]).await;
    let running = Running::start((fixture, gh)).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    running.fixture.post_user("is it ready?").await;
    let asked = || running.prompts().join("\n").contains("is it ready?");
    running.wait_until(asked, "the turn to start").await;

    let note = Some("no greeting");
    answer_with_note(&running.fixture, &tester, TESTER_PROBLEM_OPTION, note).await;
    std::fs::write(&reported, "").expect("signal");
    hears_about_the_problem(&running, "no greeting").await;
    running.stop().await;
}

#[tokio::test]
async fn the_clock_never_asks_the_tester_again_after_a_problem() {
    const OTHER: &str = "test/other";
    let later = [immediate_turn(), settle_turn()];
    let (mut fixture, gh) = fixture_with(1, &later, &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let repo = fixture.dir.path().join("repo");
    run_git(&repo, &["push", "-q", "origin", "main:test/other"]);
    let running = Running::start((fixture, gh)).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    report_a_problem(&running, "no greeting").await;

    let writer = running.fixture.store.writer();
    let test_in = async |branch: &str| {
        writer
            .set_second_target(SecondTarget {
                project_id: running.fixture.project.id,
                branch: branch.to_owned(),
                first_draft: true,
                first_label: None,
                first_assignee: None,
            })
            .await
            .expect("second target")
    };
    test_in(OTHER).await;
    running
        .fixture
        .post_user("test it in the other place")
        .await;
    running
        .card("Merge \"Add hello.txt\" into test/other?")
        .await;
    test_in(SECOND).await;
    running.set_pr(2, "mergeable", json!("CONFLICTING"));
    let in_conflict = || {
        let open = running.open();
        open.iter().any(|card| card.body_html.contains("onflict"))
    };
    running
        .wait_until(in_conflict, "the clock to see the conflict")
        .await;
    tokio::time::sleep(Duration::from_millis(1000)).await;

    let titles = running.open().into_iter().map(|card| card.title);
    let titles = titles.collect::<Vec<_>>();
    assert!(
        !titles.iter().any(|title| title == WITH_TESTER),
        "{titles:?}"
    );
    running.stop().await;
}

struct Steps {
    branch: String,
    target: String,
    own_change: String,
    task_branch: String,
}

impl Steps {
    fn read(text: &str) -> Self {
        let words = |start: &str| {
            let (_, rest) = text.split_once(start).expect("step");
            let (line, _) = rest.split_once('`').expect("end of step");
            line.split(' ').map(str::to_owned).collect::<Vec<_>>()
        };
        let made = words("`git switch --no-track -c ");
        Self {
            branch: made[0].clone(),
            target: made[1].clone(),
            own_change: words("`git cherry-pick ").remove(0),
            task_branch: words("5. `git switch ").remove(0),
        }
    }
}

fn solve(folder: &Path, fix: &Steps, text: &str) -> String {
    run_git(
        folder,
        &["switch", "-q", "--no-track", "-c", &fix.branch, &fix.target],
    );
    let picked = Command::new("git")
        .current_dir(folder)
        .args(["cherry-pick", &fix.own_change])
        .output()
        .expect("cherry-pick");
    assert!(!picked.status.success());
    std::fs::write(folder.join("hello.txt"), text).expect("solve");
    run_git(folder, &["add", "hello.txt"]);
    run_git(
        folder,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "core.editor=true",
            "commit",
            "-q",
            "--allow-empty",
        ],
    );
    let solved = git_output(folder, &["rev-parse", "HEAD"]);
    run_git(folder, &["switch", "-q", &fix.task_branch]);
    solved
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conflict_is_solved_on_its_own_branch_and_that_solution_is_reviewed() {
    let (fixture, gh) = reviewed_fixture().await;
    let other = other_computer(&fixture);
    let target = commit_on(&other, SECOND, "hello.txt", "integration\n");
    let running = Running::start((fixture, gh)).await;

    let refused = running.settle_result("git cherry-pick").await;
    assert!(
        refused.contains("Files in conflict: hello.txt."),
        "{refused}"
    );
    let fix = Steps::read(&refused);
    assert_eq!(fix.target, target);
    assert!(running.open().is_empty(), "{:?}", running.open());
    assert_eq!(running.gh.commands("create"), 1);
    let head = git_output(&running.worktree(), &["rev-parse", "HEAD"]);
    let solved = solve(&running.worktree(), &fix, "integration\nhello\n");

    running.fixture.post_user("the conflict is solved").await;
    let card = running.card(INTO_SECOND).await;
    assert_eq!(running.reviewed_heads(), [head.clone(), solved.clone()]);
    assert_eq!(running.pr(1)["headRefOid"], solved.as_str());
    assert_eq!(running.pr(0)["headRefOid"], head.as_str());
    let reviewed = format!("head {}</p>", &solved[..12]);
    assert!(card.body_html.contains(&reviewed), "{}", card.body_html);

    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    answer(&running.fixture, &tester, TESTER_CONFIRMED_OPTION).await;
    running.card(INTO_FIRST).await;
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_empty_solution_neither_skips_the_tester_nor_the_review() {
    let (fixture, gh) = reviewed_fixture().await;
    commit_on(
        &other_computer(&fixture),
        SECOND,
        "hello.txt",
        "integration\n",
    );
    let running = Running::start((fixture, gh)).await;
    let fix = Steps::read(&running.settle_result("git cherry-pick").await);
    let head = git_output(&running.worktree(), &["rev-parse", "HEAD"]);
    let empty = solve(&running.worktree(), &fix, "integration\n");

    running.fixture.post_user("the conflict is solved").await;
    let card = running.card(NOT_TESTED).await;
    assert_eq!(
        option_ids(&card),
        [OPEN_FOR_TESTER_OPTION, WITHOUT_TESTER_OPTION]
    );
    assert!(
        card.body_html
            .contains("The tester has not seen this work."),
        "{}",
        card.body_html
    );
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    assert_eq!(running.pr(0)["isDraft"], true);
    assert_eq!(running.reviewed_heads(), std::slice::from_ref(&head));

    answer(&running.fixture, &card, OPEN_FOR_TESTER_OPTION).await;
    running.card(INTO_SECOND).await;
    assert_eq!(running.reviewed_heads(), [head, empty.clone()]);
    assert_eq!(running.pr(1)["headRefOid"], empty.as_str());
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    running.stop().await;
}

#[tokio::test]
async fn a_newer_commit_takes_the_question_about_untested_work_away() {
    let (fixture, gh) = fixture_with(6, &[], &[]).await;
    commit_on(
        &other_computer(&fixture),
        SECOND,
        "hello.txt",
        "integration\n",
    );
    let running = Running::start((fixture, gh)).await;
    let fix = Steps::read(&running.settle_result("git cherry-pick").await);
    solve(&running.worktree(), &fix, "integration\n");
    let shown = || {
        let results = running.settle_results();
        let shown = |result: &&String| result.contains("untestedCard");
        results.iter().filter(shown).count()
    };
    for round in 1..=2 {
        running.fixture.post_user("offer it").await;
        running
            .wait_until(|| shown() == round, "the question")
            .await;
    }
    let asked = cards(&running.fixture, running.task.id)
        .into_iter()
        .filter(|card| card.title == NOT_TESTED)
        .count();
    assert_eq!(asked, 1, "settling again keeps one card");

    commit_in(&running.worktree(), "hello again\n");
    running.fixture.post_user("offer the newer work").await;
    running
        .wait_until(|| running.open().is_empty(), "the old question to go")
        .await;
    assert_eq!(running.gh.commands("create"), 1);
    assert_eq!(running.pr(0)["isDraft"], true);
    running.stop().await;
}

#[tokio::test]
async fn a_host_that_opens_nothing_without_a_difference_leaves_the_choice_to_the_user() {
    let (fixture, gh) = fixture_with(6, &[], &[]).await;
    commit_on(
        &other_computer(&fixture),
        SECOND,
        "hello.txt",
        "integration\n",
    );
    let running = Running::start((fixture, gh)).await;
    let fix = Steps::read(&running.settle_result("git cherry-pick").await);
    run_git(
        &running.worktree(),
        &["branch", "--no-track", &fix.branch, &fix.target],
    );
    running.fixture.post_user("nothing was left to add").await;
    let card = running.card(NOT_TESTED).await;

    answer(&running.fixture, &card, OPEN_FOR_TESTER_OPTION).await;
    let refused = || {
        running
            .open()
            .into_iter()
            .find(|card| card.body_html.contains("No commits between"))
    };
    running
        .wait_until(|| refused().is_some(), "the reason of the host")
        .await;
    let again = refused().expect("card");
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    assert_eq!(running.pr(0)["isDraft"], true);

    answer(&running.fixture, &again, WITHOUT_TESTER_OPTION).await;
    let first = running.card(INTO_FIRST).await;
    assert!(option_ids(&first).contains(&"merge"), "{}", first.body_html);
    assert_eq!(running.pr(0)["isDraft"], false);
    assert_eq!(running.gh.commands("merge"), 0, "the choice merges nothing");
    answer(&running.fixture, &first, "merge").await;
    running.wait_done().await;
    running.stop().await;
}

async fn reviewed_fixture() -> (Fixture, FakeGh) {
    let (fixture, gh) = fixture_with(6, &[], &[]).await;
    let review = reviewer_turn("looksGood", "no problems", &json!([]));
    fixture.replace_crew_script(&claude_review_script(
        &json!([crew_commit_turn(), immediate_turn()]),
        &json!([review]),
    ));
    let (writer, project) = (fixture.store.writer(), fixture.project.id);
    writer
        .set_project_crew_agent(project, AgentKind::Claude)
        .await
        .expect("crew agent");
    writer
        .set_reviewer_agent(Some(AgentKind::Claude))
        .await
        .expect("reviewer agent");
    writer
        .set_project_care(project, CareLevel::Default)
        .await
        .expect("care");
    (fixture, gh)
}

async fn start_with_a_check_that_fails_on_the_second_target() -> Running {
    let fixture = fixture_with(4, &[], &[]).await;
    start_with_a_failing_check(fixture).await
}

async fn start_with_a_failing_check((fixture, gh): (Fixture, FakeGh)) -> Running {
    let other = other_computer(&fixture);
    let repo = fixture.dir.path().join("repo");
    commit_on(&other, SECOND, "notes.txt", "integration\n");
    let main = commit_on(&other, "main", "notes.txt", "main\n");
    run_git(&repo, &["pull", "-q", "--ff-only", "origin", "main"]);
    run_git(&repo, &["tag", "needed", &main]);
    add_check(&fixture, "git merge-base --is-ancestor needed HEAD").await;
    Running::start((fixture, gh)).await
}

#[tokio::test]
async fn a_check_that_fails_on_the_second_target_holds_it_back_until_it_passes_there() {
    let running = start_with_a_check_that_fails_on_the_second_target().await;
    let failed = running.card(FAILED).await;
    assert!(failed.body_html.contains(SECOND), "{}", failed.body_html);
    assert_eq!(option_ids(&failed), [CHECK_AGAIN_OPTION, "discard"]);
    assert_eq!(running.gh.commands("create"), 1);
    let prompts = || running.prompts().join("\n");
    running
        .wait_until(
            || prompts().contains("put onto the second target `test/integration`"),
            "the failed check",
        )
        .await;

    run_git(&running.repo(), &["tag", "-f", "needed", "main~1"]);
    answer(&running.fixture, &failed, CHECK_AGAIN_OPTION).await;
    let card = running.card(INTO_SECOND).await;
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    let own_branch = Git::second_branch_name(running.task.id);
    assert_eq!(running.pr(1)["headRefName"], own_branch.as_str());
    answer(&running.fixture, &card, "merge").await;
    running.card(WITH_TESTER).await;
    running.stop().await;
}

#[tokio::test]
async fn a_refused_discard_never_asks_for_a_rebase_onto_the_second_target() {
    for in_cloud in [false, true] {
        let (fixture, gh) = fixture_with(2, &[], &[]).await;
        if in_cloud {
            work_in_cloud(&fixture).await;
        }
        let running = start_with_a_failing_check((fixture, gh)).await;
        let failed = running.card(FAILED).await;
        let newer = commit_in(&running.worktree(), "hello again\n");

        answer(&running.fixture, &failed, "discard").await;
        let heard = || {
            running
                .prompts()
                .into_iter()
                .find(|prompt| prompt.contains("Chosen option: Discard"))
        };
        running
            .wait_until(|| heard().is_some(), "the refused discard")
            .await;
        let heard = heard().expect("prompt");
        assert!(heard.contains(&newer), "{heard}");
        assert!(!heard.contains("rebase its task branch"), "{heard}");
        assert!(!heard.contains("rebaseNeeded"), "{heard}");
        assert!(running.worktree().exists());
        running.stop().await;
    }
}

#[tokio::test]
async fn a_discard_finished_after_a_stop_keeps_the_first_target_for_a_new_start() {
    let running = start_with_a_check_that_fails_on_the_second_target().await;
    let failed = running.card(FAILED).await;
    let worktree = running.worktree();
    let head = git_output(&worktree, &["rev-parse", "HEAD"]);
    let git = Git::new(running.repo(), running.worktrees());
    git.discard_task(running.task.id, &head, DiscardUncommitted::Yes)
        .await
        .expect("the part before the stop");
    assert!(!worktree.exists());

    answer(&running.fixture, &failed, "discard").await;
    running.wait_done().await;
    let base = events(&running.fixture, running.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalDiscarded { base, .. } => Some(base),
            _ => None,
        });
    assert_eq!(base.as_deref(), Some("main"));
    running.stop().await;
}

#[tokio::test]
async fn work_that_fails_on_the_second_target_can_be_discarded() {
    let running = start_with_a_check_that_fails_on_the_second_target().await;
    let failed = running.card(FAILED).await;
    answer(&running.fixture, &failed, "discard").await;
    running.wait_done().await;
    let receipt = cards(&running.fixture, running.task.id)
        .into_iter()
        .find(|card| card.title == "Discarded: Add hello.txt")
        .expect("receipt");
    assert!(
        receipt.body_html.contains(FIRST_URL),
        "{}",
        receipt.body_html
    );
    running.stop().await;
}

#[tokio::test]
async fn discard_on_the_second_card_names_both_pull_requests() {
    let running = Running::start(fixture_with(1, &[], &[]).await).await;
    let card = running.card(INTO_SECOND).await;
    let branch = format!("refs/heads/{}", Git::local_branch_name(running.task.id));
    assert!(ref_exists(&running.repo(), &branch));
    answer(&running.fixture, &card, "discard").await;
    running.wait_done().await;

    assert!(!ref_exists(&running.repo(), &branch));
    assert!(!running.worktree().exists());
    let receipt = cards(&running.fixture, running.task.id)
        .into_iter()
        .find(|card| card.title == "Discarded: Add hello.txt")
        .expect("receipt");
    for url in [FIRST_URL, SECOND_URL] {
        assert!(receipt.body_html.contains(url), "{}", receipt.body_html);
    }
    assert_eq!(running.gh.commands("merge"), 0);
    running.stop().await;
}

#[tokio::test]
async fn a_first_pull_request_from_before_the_setting_is_named_on_discard_too() {
    let (fixture, gh) = fixture_with(3, &[], &[]).await;
    let (writer, project) = (fixture.store.writer(), fixture.project.id);
    let setting = fixture.read(|reader| reader.second_target(project));
    writer
        .remove_second_target(project)
        .await
        .expect("turn off");
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_FIRST).await;
    writer
        .set_second_target(setting.expect("setting"))
        .await
        .expect("turn on");

    running.fixture.post_user("offer it to the tester").await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "discard").await;
    running.wait_done().await;

    let receipt = cards(&running.fixture, running.task.id)
        .into_iter()
        .find(|card| card.title == "Discarded: Add hello.txt")
        .expect("receipt");
    for url in [FIRST_URL, SECOND_URL] {
        assert!(receipt.body_html.contains(url), "{}", receipt.body_html);
    }
    running.stop().await;
}

fn commit_in(folder: &Path, text: &str) -> String {
    std::fs::write(folder.join("hello.txt"), text).expect("write");
    run_git(folder, &["add", "hello.txt"]);
    run_git(
        folder,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "more",
        ],
    );
    git_output(folder, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn the_tester_is_not_asked_about_old_work_while_newer_work_is_on_its_way() {
    let running = Running::start(fixture_with(6, &[], &[]).await).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    running.card(WITH_TESTER).await;
    commit_on(
        &other_computer(&running.fixture),
        SECOND,
        "hello.txt",
        "integration\n",
    );
    commit_in(&running.worktree(), "hello again\n");

    let refusals = || {
        let results = running.settle_results();
        let refused = |result: &&String| result.contains("git cherry-pick");
        results.iter().filter(refused).count()
    };
    for round in 1..=2 {
        running.fixture.post_user("offer the newer work").await;
        running
            .wait_until(|| refusals() == round, "the conflict")
            .await;
    }

    let asked = cards(&running.fixture, running.task.id)
        .into_iter()
        .filter(|card| card.title == WITH_TESTER)
        .count();
    assert_eq!(asked, 1);
    assert!(running.open().is_empty(), "{:?}", running.open());
    running.stop().await;
}

#[tokio::test]
async fn work_that_left_the_second_target_before_the_test_is_offered_again() {
    let running = Running::start(fixture_with(4, &[], &[]).await).await;
    let before = git_output(&running.repo(), &["rev-parse", "main"]);
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    running.card(WITH_TESTER).await;

    let reset = format!("{before}:refs/heads/{SECOND}");
    run_git(
        &running.repo(),
        &["push", "-q", "--force", "origin", &reset],
    );
    running.fixture.post_user("the branch was reset").await;
    let card = running.card(INTO_SECOND).await;

    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    answer(&running.fixture, &tester, TESTER_CONFIRMED_OPTION).await;
    running.card(INTO_FIRST).await;
    running.stop().await;
}

#[tokio::test]
async fn work_that_left_the_second_target_is_offered_again_after_a_reported_problem() {
    let later = [immediate_turn(), settle_turn()];
    let running = Running::start(fixture_with(1, &later, &[]).await).await;
    let before = git_output(&running.repo(), &["rev-parse", "main"]);
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    let reported = running.card(WITH_TESTER).await;

    let reset = format!("{before}:refs/heads/{SECOND}");
    run_git(
        &running.repo(),
        &["push", "-q", "--force", "origin", &reset],
    );
    report_a_problem(&running, "the fix is not there").await;
    running.fixture.post_user("the code is right").await;
    running
        .wait_until(|| !running.open().is_empty(), "the next card")
        .await;

    let open = running.open();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].title, INTO_SECOND);
    assert!(
        open[0].body_html.contains(THIRD_URL),
        "{}",
        open[0].body_html
    );
    answer(&running.fixture, &open[0], "merge").await;
    let tester = running.card(WITH_TESTER).await;
    assert_ne!(tester.id, reported.id);
    assert!(tester.body_html.contains(THIRD_URL), "{}", tester.body_html);
    running.stop().await;
}

#[tokio::test]
async fn a_conflict_with_the_first_target_after_the_test_takes_the_confirmation_away() {
    let running = Running::start(fixture_with(6, &[], &[]).await).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    let tester = running.card(WITH_TESTER).await;
    answer(&running.fixture, &tester, TESTER_CONFIRMED_OPTION).await;
    running.card(INTO_FIRST).await;

    let folder = running.worktree();
    let ours = std::fs::read_to_string(folder.join("hello.txt")).expect("hello.txt");
    commit_on(
        &other_computer(&running.fixture),
        "main",
        "hello.txt",
        "main\n",
    );
    run_git(&folder, &["fetch", "-q", "origin", "main"]);
    let merged = Command::new("git")
        .current_dir(&folder)
        .args(["merge", "-q", "FETCH_HEAD"])
        .output()
        .expect("merge");
    assert!(!merged.status.success());
    let head = commit_in(&folder, &ours);

    running.fixture.post_user("the conflict is solved").await;
    let fix = Steps::read(&running.settle_result("git cherry-pick").await);
    assert!(running.open().is_empty(), "{:?}", running.open());
    run_git(
        &folder,
        &["switch", "-q", "--no-track", "-c", &fix.branch, &fix.target],
    );
    let picked = Command::new("git")
        .current_dir(&folder)
        .args(["cherry-pick", &fix.own_change])
        .output()
        .expect("cherry-pick");
    assert!(!picked.status.success());
    run_git(&folder, &["cherry-pick", "--skip"]);
    run_git(&folder, &["switch", "-q", &fix.task_branch]);

    running.fixture.post_user("nothing was left to add").await;
    let asked = running.card(NOT_TESTED).await;
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    answer(&running.fixture, &asked, WITHOUT_TESTER_OPTION).await;
    let first = running.card(INTO_FIRST).await;
    assert!(first.body_html.contains(&head), "{}", first.body_html);
    assert!(option_ids(&first).contains(&"merge"), "{}", first.body_html);
    assert_eq!(running.gh.commands("create"), 2);
    answer(&running.fixture, &first, "merge").await;
    running.wait_done().await;
    running.stop().await;
}

#[tokio::test]
async fn the_clock_follows_a_second_pull_request_that_ended_on_the_host() {
    let (mut fixture, gh) = fixture_with(1, &[settle_turn()], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    running.set_pr(1, "state", json!("CLOSED"));
    let closed = || {
        cards(&running.fixture, running.task.id)
            .into_iter()
            .find(|card| card.title == "Closed before the test: Add hello.txt")
    };
    running.wait_until(|| closed().is_some(), "the note").await;
    running
        .wait_until(|| running.open().is_empty(), "the old card to go")
        .await;

    running.fixture.post_user("offer it again").await;
    let card = running.card(INTO_SECOND).await;
    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    running.set_pr(2, "state", json!("MERGED"));
    running.card(WITH_TESTER).await;
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    assert_eq!(running.gh.commands("merge"), 0);
    running.stop().await;
}

#[tokio::test]
async fn the_clock_moves_the_second_pull_request_when_its_target_moved_into_a_conflict() {
    let (mut fixture, gh) = fixture_with(1, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    let repo = fixture.dir.path().join("repo");
    commit_on(&other, "main", "notes.txt", "main\n");
    run_git(&repo, &["pull", "-q", "--ff-only", "origin", "main"]);
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;

    commit_on(&other, SECOND, "notes.txt", "integration\n");
    running.set_pr(1, "mergeable", json!("CONFLICTING"));
    running
        .wait_until(
            || running.requests().len() == 3,
            "a pull request from the branch for this target only",
        )
        .await;
    let card = running.card(INTO_SECOND).await;
    running
        .wait_until(|| running.open().len() == 1, "one card")
        .await;
    assert!(
        running.open()[0].body_html.contains(THIRD_URL),
        "{}",
        card.body_html
    );
    assert_eq!(running.pr(1)["state"], "CLOSED");
    running.stop().await;
}

#[tokio::test]
async fn newer_work_reaches_an_open_second_pull_request_when_its_checks_passed() {
    let (fixture, gh) = fixture_with(6, &[], &[]).await;
    add_check(&fixture, "git --version").await;
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let newer = commit_in(&running.worktree(), "hello again\n");

    running.fixture.post_user("offer the newer work").await;
    let offered = || {
        running
            .requests()
            .iter()
            .any(|request| request.target == SECOND && request.head == newer)
    };
    running
        .wait_until(offered, "the newer work in the second pull request")
        .await;

    let card = running.card(INTO_SECOND).await;
    assert!(card.body_html.contains(SECOND_URL), "{}", card.body_html);
    assert_eq!(running.open().len(), 1, "{:?}", running.open());
    answer(&running.fixture, &card, "merge").await;
    running.card(WITH_TESTER).await;
    assert_eq!(running.pr(1)["headRefOid"], newer.as_str());
    running.stop().await;
}

#[tokio::test]
async fn newer_work_that_fails_beside_an_open_second_pull_request_gets_its_own_card() {
    let (mut fixture, gh) = fixture_with(8, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    let repo = fixture.dir.path().join("repo");
    commit_on(&other, SECOND, "notes.txt", "integration\n");
    let main = commit_on(&other, "main", "notes.txt", "main\n");
    run_git(&repo, &["pull", "-q", "--ff-only", "origin", "main"]);
    run_git(&repo, &["tag", "needed", "main~1"]);
    add_check(&fixture, "git merge-base --is-ancestor needed HEAD").await;
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let before = running.requests();

    run_git(&repo, &["tag", "-f", "needed", &main]);
    let newer = commit_in(&running.worktree(), "hello again\n");
    running.fixture.post_user("offer the newer work").await;
    let failed = running.card(FAILED).await;
    assert!(failed.body_html.contains(SECOND), "{}", failed.body_html);
    assert_eq!(option_ids(&failed), [CHECK_AGAIN_OPTION, "discard"]);
    assert_eq!(running.requests().last(), before.last());
    let rounds = || {
        events(&running.fixture, running.task.id)
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::ChecksStarted { base, head, .. } if base == SECOND => Some(head),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let checked = rounds();
    let prepared = checked.last().expect("a round for the newer work").clone();
    assert_ne!(prepared, before.last().expect("second").head);
    let failed_for = format!("did not pass for commit {}", &prepared[..12]);
    let shown = || {
        running
            .open()
            .into_iter()
            .find(|card| card.body_html.contains(&failed_for))
    };
    running
        .wait_until(|| shown().is_some(), "the failed check on the second card")
        .await;
    let shown = shown().expect("card");
    assert!(shown.body_html.contains(SECOND_URL), "{}", shown.body_html);

    run_git(&repo, &["tag", "-f", "needed", "main~1"]);
    answer(&running.fixture, &shown, CHECK_AGAIN_OPTION).await;
    running
        .wait_until(|| rounds().len() > checked.len(), "a new round of checks")
        .await;
    assert_eq!(rounds()[checked.len()], prepared);
    let offered = || {
        running
            .requests()
            .iter()
            .any(|request| request.target == SECOND && request.task_head == newer)
    };
    running
        .wait_until(offered, "the newer work in the second pull request")
        .await;
    running.card(INTO_SECOND).await;
    running
        .wait_until(|| running.open().len() == 1, "one card")
        .await;
    running.stop().await;
}

async fn press_check_again(running: &Running, offered: &Card) -> Card {
    answer(&running.fixture, offered, "merge").await;
    let held = || {
        running
            .open()
            .into_iter()
            .find(|card| option_ids(card).contains(&CHECK_AGAIN_OPTION))
    };
    running
        .wait_until(|| held().is_some(), "a card that offers to check again")
        .await;
    answer(&running.fixture, &held().expect("card"), CHECK_AGAIN_OPTION).await;
    let note = || {
        cards(&running.fixture, running.task.id)
            .into_iter()
            .find(|card| card.title == "Not updated yet: Add hello.txt")
    };
    running.wait_until(|| note().is_some(), "the reason").await;
    note().expect("note")
}

#[tokio::test]
async fn checking_again_says_that_newer_work_is_not_finished_without_a_conflict() {
    let running = Running::start(fixture_with(1, &[], &[]).await).await;
    let offered = running.card(INTO_SECOND).await;
    let before = running.requests();
    let newer = commit_in(&running.worktree(), "half done\n");

    let note = press_check_again(&running, &offered).await;
    assert!(
        note.body_html.contains("not finished yet"),
        "{}",
        note.body_html
    );
    assert!(note.body_html.contains(&newer[..12]), "{}", note.body_html);
    assert_eq!(running.requests(), before);
    running.stop().await;
}

#[tokio::test]
async fn checking_again_names_the_conflict_that_holds_finished_work_back() {
    let later = [immediate_turn(), immediate_turn(), settle_turn()];
    let running = Running::start(fixture_with(2, &later, &[]).await).await;
    let offered = running.card(INTO_SECOND).await;
    let other = other_computer(&running.fixture);
    commit_on(&other, SECOND, "hello.txt", "integration\n");
    let newer = commit_in(&running.worktree(), "hello again\n");
    running.fixture.post_user("offer the newer work").await;
    let refused = running.settle_result("git cherry-pick").await;

    let note = press_check_again(&running, &offered).await;
    for part in ["conflicts with", SECOND, "hello.txt", &newer[..12]] {
        assert!(note.body_html.contains(part), "{}", note.body_html);
    }
    running
        .wait_until(
            || running.prompts().join("\n").contains("conflicts with"),
            "the assistant to hear about the conflict",
        )
        .await;

    let solved = solve(
        &running.worktree(),
        &Steps::read(&refused),
        "integration\nhello again\n",
    );
    let held = running
        .open()
        .into_iter()
        .find(|card| option_ids(card).contains(&CHECK_AGAIN_OPTION))
        .expect("the second card");
    answer(&running.fixture, &held, CHECK_AGAIN_OPTION).await;
    let offered = || {
        running
            .requests()
            .iter()
            .any(|request| request.target == SECOND && request.head == solved)
    };
    running
        .wait_until(offered, "the solution in a second pull request")
        .await;
    running.stop().await;
}

async fn conflict_after_opening(running: &Running, file: &str) -> String {
    let offered = running.card(INTO_SECOND).await;
    let other = other_computer(&running.fixture);
    commit_on(&other, SECOND, file, "integration\n");
    running.set_pr(1, "mergeable", json!("CONFLICTING"));

    let note = press_check_again(running, &offered).await;
    for part in ["conflicts with", SECOND, file] {
        assert!(note.body_html.contains(part), "{}", note.body_html);
    }
    assert!(!note.body_html.contains("git "), "{}", note.body_html);
    let heard = || {
        running
            .prompts()
            .into_iter()
            .find(|prompt| prompt.contains("`git cherry-pick "))
    };
    running
        .wait_until(|| heard().is_some(), "the steps to solve the conflict")
        .await;
    let heard = heard().expect("prompt");
    assert!(!heard.contains("new commits on its task branch"), "{heard}");
    heard
}

#[tokio::test]
async fn checking_again_gives_the_assistant_the_steps_for_a_conflict_that_came_later() {
    let later = [immediate_turn(), immediate_turn(), settle_turn()];
    let running = Running::start(fixture_with(1, &later, &[]).await).await;
    let heard = conflict_after_opening(&running, "hello.txt").await;
    assert!(heard.contains("steer_crewmate"), "{heard}");

    let solved = solve(
        &running.worktree(),
        &Steps::read(&heard),
        "integration\nhello\n",
    );
    running.fixture.post_user("the conflict is solved").await;
    let offered = || {
        running
            .requests()
            .iter()
            .any(|request| request.target == SECOND && request.head == solved)
    };
    running
        .wait_until(offered, "the solution in a second pull request")
        .await;
    running.stop().await;
}

#[tokio::test]
async fn checking_again_gives_the_user_the_steps_when_the_crewmate_is_in_the_cloud() {
    let (fixture, gh) = fixture_with(1, &[], &[]).await;
    work_in_cloud(&fixture).await;
    let running = Running::start((fixture, gh)).await;
    let heard = conflict_after_opening(&running, "cloud.txt").await;
    assert!(heard.contains("Give the user these steps"), "{heard}");
    assert!(!heard.contains("steer_crewmate"), "{heard}");
    running.stop().await;
}

#[tokio::test]
async fn the_clock_checks_no_older_commit_while_the_task_has_newer_work() {
    let (mut fixture, gh) = fixture_with(6, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    add_check(&fixture, "git --version").await;
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let checked_against = |target: &str| {
        events(&running.fixture, running.task.id)
            .into_iter()
            .filter_map(|event| match event.kind {
                TaskEventKind::ChecksStarted {
                    base_head, head, ..
                } if base_head == target => Some(head),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let older = git_output(&running.worktree(), &["rev-parse", "HEAD"]);
    let target = commit_on(&other, SECOND, "notes.txt", "one\n");
    running
        .wait_until(
            || checked_against(&target) == [older.as_str()],
            "the open pull request to be checked against its new target",
        )
        .await;

    let newer = commit_in(&running.worktree(), "hello again\n");
    let target = commit_on(&other, SECOND, "notes.txt", "two\n");
    let looks = running.gh.commands("view");
    running
        .wait_until(
            || running.gh.commands("view") >= looks + 6,
            "the clock to look again",
        )
        .await;
    assert!(checked_against(&target).is_empty());

    running.fixture.post_user("offer the newer work").await;
    running
        .wait_until(
            || {
                running
                    .requests()
                    .iter()
                    .any(|request| request.target == SECOND && request.head == newer)
            },
            "the newer work in the second pull request",
        )
        .await;
    assert_eq!(checked_against(&target), [newer.as_str()]);
    running.stop().await;
}

#[tokio::test]
async fn work_that_is_not_settled_stays_off_the_second_target() {
    let later = [immediate_turn(), settle_turn()];
    let (mut fixture, gh) = fixture_with(1, &later, &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    let repo = fixture.dir.path().join("repo");
    commit_on(&other, "main", "notes.txt", "main\n");
    run_git(&repo, &["pull", "-q", "--ff-only", "origin", "main"]);
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let settled = git_output(&running.worktree(), &["rev-parse", "HEAD"]);
    let newer = commit_in(&running.worktree(), "half done\n");
    commit_on(&other, SECOND, "notes.txt", "integration\n");
    running.set_pr(1, "mergeable", json!("CONFLICTING"));

    let conflict_card = || {
        running
            .open()
            .into_iter()
            .find(|card| card.body_html.contains("conflicts with"))
    };
    let own_branch = format!("refs/heads/{}", Git::second_branch_name(running.task.id));
    let assert_untouched = || {
        assert_eq!(running.requests().len(), 2, "{:?}", running.requests());
        assert_eq!(running.pr(1)["state"], "OPEN");
        let on_origin = git_output(&repo, &["ls-remote", "origin"]);
        assert!(!on_origin.contains(&own_branch), "{on_origin}");
        assert!(!on_origin.contains(&newer), "{on_origin}");
        assert!(on_origin.contains(&settled), "{on_origin}");
    };
    running
        .wait_until(|| conflict_card().is_some(), "the conflict on the card")
        .await;
    let looks = running.gh.commands("view");
    running
        .wait_until(
            || running.gh.commands("view") >= looks + 6,
            "the clock to look again",
        )
        .await;
    assert_untouched();

    let pressed = conflict_card().expect("card");
    answer(&running.fixture, &pressed, CHECK_AGAIN_OPTION).await;
    let note = || {
        cards(&running.fixture, running.task.id)
            .into_iter()
            .find(|card| card.title == "Not updated yet: Add hello.txt")
    };
    running.wait_until(|| note().is_some(), "the reason").await;
    let reason = note().expect("note").body_html;
    assert!(reason.contains("not finished yet"), "{reason}");
    assert!(reason.contains(&newer[..12]), "{reason}");
    running
        .wait_until(
            || running.prompts().join("\n").contains("not finished yet"),
            "the assistant to hear the reason",
        )
        .await;
    assert!(conflict_card().is_some(), "{:?}", running.open());
    assert_untouched();

    running.fixture.post_user("offer the newer work").await;
    running
        .wait_until(
            || {
                running
                    .open()
                    .iter()
                    .any(|card| card.body_html.contains(THIRD_URL))
            },
            "the pull request with the settled work",
        )
        .await;
    assert_eq!(running.pr(1)["state"], "CLOSED");
    let on_second = format!("{own_branch}:hello.txt");
    run_git(
        &repo,
        &[
            "fetch",
            "-q",
            "origin",
            &format!("+{own_branch}:{own_branch}"),
        ],
    );
    assert_eq!(git_output(&repo, &["show", &on_second]), "half done");
    running.stop().await;
}

#[tokio::test]
async fn a_first_pull_request_that_was_merged_by_hand_ends_the_task_while_the_tester_looks() {
    let (mut fixture, gh) = fixture_with(1, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let running = Running::start((fixture, gh)).await;
    let card = running.card(INTO_SECOND).await;
    answer(&running.fixture, &card, "merge").await;
    running.card(WITH_TESTER).await;
    running.set_pr(0, "state", json!("MERGED"));
    running.wait_done().await;
    assert!(running.open().is_empty(), "{:?}", running.open());
    running.stop().await;
}

fn opened_events(running: &Running) -> usize {
    let opened = |kind: &TaskEventKind| {
        let TaskEventKind::OnSecondTarget { step } = kind else {
            return false;
        };
        matches!(**step, TaskEventKind::PullRequestOpened { .. })
    };
    events(&running.fixture, running.task.id)
        .iter()
        .filter(|event| opened(&event.kind))
        .count()
}

impl Running {
    fn second_head(&self) -> String {
        let mut requests = self.requests().into_iter().rev();
        let second = requests.find(|request| request.target != "main");
        second.expect("a second pull request").head
    }

    fn stands_on(&self, tip: &str) -> bool {
        let head = self.second_head();
        git_output(&self.repo(), &["log", "-1", "--format=%P", &head]) == tip
    }
}

#[tokio::test]
async fn the_clock_moves_work_that_is_behind_once_for_each_tip() {
    let (mut fixture, gh) = fixture_with(1, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    let tip = commit_on(&other, SECOND, "notes.txt", "integration\n");
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let head = running.pr(0)["headRefOid"].clone();
    let task_branch = Git::branch_name(running.task.id);
    let on_origin = || {
        git_output(
            &running.repo(),
            &["ls-remote", "origin", &format!("refs/heads/{task_branch}")],
        )
    };
    let before = on_origin();

    running.set_pr(1, "mergeStateStatus", json!("BEHIND"));
    let moved = || {
        running
            .open()
            .iter()
            .any(|card| card.body_html.contains(THIRD_URL))
    };
    running
        .wait_until(moved, "the pull request on the tip")
        .await;
    assert!(running.stands_on(&tip), "{}", running.pr(2));
    assert_eq!(running.pr(1)["state"], "CLOSED");
    assert_eq!(on_origin(), before, "the task branch stays as it is");
    assert_eq!(running.pr(0)["headRefOid"], head);

    running.set_pr(2, "mergeStateStatus", json!("BEHIND"));
    let stuck = || {
        let open = running.open();
        open.iter()
            .any(|card| card.body_html.contains("crewdeck makes no new one"))
    };
    running.wait_until(stuck, "the reason of the host").await;
    let (requests, opened) = (running.requests(), opened_events(&running));
    let shown = cards(&running.fixture, running.task.id).len();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(running.requests(), requests);
    assert_eq!(opened_events(&running), opened);
    assert_eq!(cards(&running.fixture, running.task.id).len(), shown);

    let tip = commit_on(&other, SECOND, "notes.txt", "more\n");
    running
        .wait_until(|| running.stands_on(&tip), "the commit on the new tip")
        .await;
    running.set_pr(2, "mergeStateStatus", json!("CLEAN"));
    let card = running.card(INTO_SECOND).await;
    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    assert_eq!(running.gh.commands("create"), 3);
    running.stop().await;
}

#[tokio::test]
async fn the_clock_joins_a_conflict_that_only_the_host_sees() {
    let (mut fixture, gh) = fixture_with(1, &[], &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    commit_on(&other, SECOND, ".gitattributes", "hello.txt merge=union\n");
    let tip = commit_on(&other, SECOND, "hello.txt", "integration\n");
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    assert_eq!(running.pr(1)["headRefOid"], running.pr(0)["headRefOid"]);

    running.set_pr(1, "mergeable", json!("CONFLICTING"));
    let moved = || {
        running
            .open()
            .iter()
            .any(|card| card.body_html.contains(THIRD_URL))
    };
    running
        .wait_until(moved, "the pull request on the tip")
        .await;

    assert!(running.stands_on(&tip), "{}", running.pr(2));
    let head = running.second_head();
    let text = git_output(&running.repo(), &["show", &format!("{head}:hello.txt")]);
    assert!(
        text.contains("integration") && text.contains("hello"),
        "{text}"
    );
    running.stop().await;
}

#[tokio::test]
async fn settling_and_checking_again_move_work_that_is_behind_too() {
    for by_settling in [true, false] {
        let running = Running::start(fixture_with(6, &[], &[]).await).await;
        let offered = running.card(INTO_SECOND).await;
        let other = other_computer(&running.fixture);
        let tip = commit_on(&other, SECOND, "notes.txt", "integration\n");
        running.set_pr(1, "mergeStateStatus", json!("BEHIND"));
        if by_settling {
            running.fixture.post_user("offer it again").await;
        } else {
            answer(&running.fixture, &offered, "merge").await;
            let held = || {
                let mut open = running.open().into_iter();
                open.find(|card| option_ids(card).contains(&CHECK_AGAIN_OPTION))
            };
            running
                .wait_until(|| held().is_some(), "the refused merge")
                .await;
            let held = held().expect("card");
            answer(&running.fixture, &held, CHECK_AGAIN_OPTION).await;
        }
        let moved = || {
            running
                .open()
                .iter()
                .any(|card| card.body_html.contains(THIRD_URL))
        };
        running
            .wait_until(moved, "the pull request on the tip")
            .await;
        assert!(running.stands_on(&tip), "{}", running.pr(2));
        assert_eq!(running.gh.commands("merge"), 0);
        running.stop().await;
    }
}

#[tokio::test]
async fn a_solution_made_by_hand_is_reviewed_again_on_the_new_tip() {
    let (fixture, gh) = reviewed_fixture().await;
    let other = other_computer(&fixture);
    commit_on(&other, SECOND, "hello.txt", "integration\n");
    let running = Running::start((fixture, gh)).await;
    let fix = Steps::read(&running.settle_result("git cherry-pick").await);
    let solved = solve(&running.worktree(), &fix, "integration\nhello\n");
    running.fixture.post_user("the conflict is solved").await;
    running.card(INTO_SECOND).await;

    let tip = commit_on(&other, SECOND, "notes.txt", "integration\n");
    running.set_pr(1, "mergeStateStatus", json!("BEHIND"));
    running.fixture.post_user("offer it again").await;
    running
        .wait_until(|| running.stands_on(&tip), "the solution on the tip")
        .await;

    let moved = running.second_head();
    assert_ne!(moved, solved);
    assert_eq!(running.reviewed_heads().last(), Some(&moved));
    let text = git_output(&running.repo(), &["show", &format!("{moved}:hello.txt")]);
    assert_eq!(text, "integration\nhello");
    running.stop().await;
}

#[tokio::test]
async fn work_that_moves_to_a_new_tip_passes_its_own_checks_first() {
    let later = [settle_turn(), settle_turn(), settle_turn()];
    let (mut fixture, gh) = fixture_with(3, &later, &[]).await;
    fixture.pull_request_poll = Duration::from_millis(50);
    let other = other_computer(&fixture);
    let tip = commit_on(&other, SECOND, "notes.txt", "integration\n");
    add_check(&fixture, "git --version").await;
    let running = Running::start((fixture, gh)).await;
    running.card(INTO_SECOND).await;
    let open = running.second_head();
    let checked = || {
        let started = events(&running.fixture, running.task.id);
        let started = started.into_iter().filter_map(|event| match event.kind {
            TaskEventKind::ChecksStarted { base, head, .. } if base == SECOND => Some(head),
            _ => None,
        });
        started.collect::<Vec<_>>()
    };
    assert_eq!(checked(), std::slice::from_ref(&open));

    running.set_pr(1, "mergeStateStatus", json!("BEHIND"));
    running
        .wait_until(|| running.second_head() != open, "the commit on the tip")
        .await;

    assert!(running.stands_on(&tip), "{}", running.pr(2));
    assert_eq!(checked(), [open, running.second_head()]);
    let card = running.card(INTO_SECOND).await;
    assert!(card.body_html.contains(THIRD_URL), "{}", card.body_html);
    running.stop().await;
}

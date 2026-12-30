use std::path::PathBuf;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::{Assistant, MAX_TURN_ATTEMPTS};
use crewdeck_crew::CrewSupervisor;
use crewdeck_store::BatchState;
use crewdeck_types::{Card, CardShape, CareLevel, FinishMode, TaskEventKind, TaskId, TaskState};
use serde_json::{Value, json};

use crate::batch::{
    Finished, Shelf, add_check, after_signal, batch_refs, batch_state, commit, is_open, settle,
    settle_results, wait_for_prompt,
};
use crate::finish::{answer, answer_with_note, cards, events, run_git, task, wait_until};
use crate::review::{install_crew_script, reviewer_turn};
use crate::support::{
    FakeGh, base_script, git_output, immediate_turn, received_prompts,
    run_with_three_quarters_of_the_stack,
};

const NO_SHARED_CARD: &str = "No shared card for pull requests into main";

struct Requests {
    shelf: Shelf,
    gh: FakeGh,
}

struct Running {
    requests: Requests,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
}

impl Requests {
    async fn new(care: CareLevel) -> Self {
        let mut shelf = Shelf::new(care).await;
        let gh = FakeGh::install(shelf.fixture.dir.path(), &shelf.repo);
        gh.set("squashesOnRemote", Value::from(true));
        shelf.fixture.gh_search_path = Some(gh.search_path.clone());
        shelf
            .fixture
            .store
            .writer()
            .set_project_finish_mode(shelf.fixture.project.id, FinishMode::PullRequest)
            .await
            .expect("finish mode");
        Self { shelf, gh }
    }

    async fn under_timed_review() -> Self {
        let mut requests = Self::new(CareLevel::Default).await;
        requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
        install_crew_script(
            &requests.shelf.fixture,
            &json!([immediate_turn()]),
            "sonnet",
            &json!([reviewer_turn("looksGood", "they fit", &json!([]))]),
            &["swe-2-1-medium", "sonnet"],
        );
        requests
    }

    async fn pair() -> (Self, Finished, Finished) {
        let requests = Self::new(CareLevel::Quick).await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        (requests, one, two)
    }

    fn origin(&self) -> PathBuf {
        self.shelf.fixture.dir.path().join("origin.git")
    }

    fn target(&self) -> String {
        git_output(&self.origin(), &["rev-parse", "refs/heads/main"])
    }

    fn files_on_target(&self) -> String {
        git_output(
            &self.origin(),
            &["ls-tree", "--name-only", "refs/heads/main"],
        )
    }

    fn squashed_since(&self, base: &str) -> String {
        git_output(
            &self.origin(),
            &["log", "--reverse", "--format=%s", &format!("{base}..main")],
        )
    }

    fn notes(&self, title: &str) -> Vec<Card> {
        self.shelf
            .fixture
            .tasks()
            .iter()
            .flat_map(|task| cards(&self.shelf.fixture, task.id))
            .filter(|card| card.shape == CardShape::Note && card.title == title)
            .collect()
    }

    async fn wait_for_note(&self, title: &str) -> Card {
        self.shelf
            .fixture
            .wait_through_steps(|| !self.notes(title).is_empty(), title)
            .await;
        self.notes(title).remove(0)
    }

    fn own_card(&self, id: TaskId) -> Option<Card> {
        cards(&self.shelf.fixture, id)
            .into_iter()
            .find(|card| card.together.is_empty() && is_open(card))
    }

    fn combined_reviews(&self, lead: &Finished) -> usize {
        events(&self.shelf.fixture, lead.id)
            .iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    TaskEventKind::ReviewRequested { request, .. } if request.head != lead.head
                )
            })
            .count()
    }

    fn batches_with(&self, done: &Finished) -> usize {
        let project_id = self.shelf.fixture.project.id;
        self.shelf
            .fixture
            .read(|reader| reader.tasks_ever_batched(project_id, "main"))
            .iter()
            .filter(|task| task.task_id == done.id)
            .count()
    }

    fn assert_own_cards_offer_merge(&self, tasks: &[&Finished]) {
        for done in tasks {
            let own = self.own_card(done.id).expect("own card");
            assert!(own.offers("merge"), "{own:?}");
        }
    }

    async fn two_more_looks(&self) {
        let open = self.shelf.fixture.tasks().len();
        for _ in 0..3 {
            let looked = self.gh.commands("view");
            self.shelf
                .fixture
                .wait_through_steps(
                    || self.gh.commands("view") >= looked + open,
                    "one more look at every pull request",
                )
                .await;
        }
    }

    fn assert_own_card_waits(&self, done: &Finished) {
        let own = self.own_card(done.id).expect("own card");
        assert!(!own.offers("merge"), "{own:?}");
    }

    fn set_pr(&self, index: usize, field: &str, value: Value) {
        let mut prs = self.gh.state()["prs"].clone();
        prs[index][field] = value;
        self.gh.set("prs", prs);
    }

    fn merge_slowly(&self) {
        self.gh.set("mergeMode", Value::from("mergesThenHangs"));
        self.gh.set("hangSeconds", Value::from(2));
    }

    fn state_of(&self, id: TaskId) -> TaskState {
        task(&self.shelf.fixture, id).state
    }

    async fn start(self) -> Running {
        let (assistant, crew) = self.shelf.fixture.start().await;
        Running {
            requests: self,
            assistant,
            crew,
        }
    }

    async fn settled(self, tasks: &[&Finished], more: &[Value]) -> Running {
        let mut turns = vec![settle("done", tasks)];
        turns.extend_from_slice(more);
        self.shelf.script(&turns);
        let running = self.start().await;
        running.shelf().fixture.post_user("settle them").await;
        running
            .shelf()
            .fixture
            .wait_through_steps(
                || settle_results(&running.shelf().fixture).len() == tasks.len(),
                "the settles",
            )
            .await;
        running
    }
}

impl Running {
    fn shelf(&self) -> &Shelf {
        &self.requests.shelf
    }

    async fn stop(self) {
        self.requests
            .shelf
            .fixture
            .stop(self.assistant, self.crew)
            .await;
    }

    async fn quit(self) -> Requests {
        self.assistant
            .finish(std::future::ready(()))
            .await
            .expect("assistant stop");
        self.crew.shutdown().await;
        self.requests
    }
}

fn push_foreign_work(requests: &Requests) {
    let dir = requests.shelf.fixture.dir.path();
    run_git(dir, &["clone", "-q", "-b", "main", "origin.git", "other"]);
    let other = dir.join("other");
    for (name, value) in [("name", "Other"), ("email", "other@example.invalid")] {
        run_git(&other, &["config", &format!("user.{name}"), value]);
    }
    commit(&other, "foreign.txt", "foreign\n", "foreign work");
    run_git(&other, &["push", "-q", "origin", "main"]);
}

fn host_check(status: &str, conclusion: &str) -> Value {
    json!([{
        "__typename": "CheckRun",
        "name": "test",
        "status": status,
        "conclusion": conclusion,
        "detailsUrl": "https://github.com/checks/test"
    }])
}

fn strict_ruleset() -> Value {
    json!({"baseRef": {
        "branchProtectionRule": null,
        "refUpdateRule": null,
        "rules": {"nodes": [
            {"parameters": null},
            {"parameters": {}},
            {"parameters": {"strictRequiredStatusChecksPolicy": true}}
        ]}
    }})
}

fn hidden_protection() -> Value {
    json!({"baseRef": {
        "branchProtectionRule": null,
        "refUpdateRule": {"requiredStatusCheckContexts": ["test"]},
        "rules": {"nodes": []}
    }})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_press_merges_the_pull_requests_one_after_another() {
    let requests = Requests::new(CareLevel::Quick).await;
    let shelf = &requests.shelf;
    let one = shelf.finished("Add one", "shared.txt", "one\n").await;
    let clash = shelf.finished("Add <clash>", "shared.txt", "clash\n").await;
    let two = shelf.finished("Add two", "two.txt", "two\n").await;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    requests.gh.set("undecidedViewsAfterMerge", Value::from(5));
    let base = requests.target();
    let running = requests.settled(&[&one, &clash, &two, &three], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;

    assert_eq!(card.title, "Merge these 3 pull requests?");
    assert_eq!(card.together, [one.id, two.id, three.id]);
    let CardShape::Decision { options, .. } = &card.shape else {
        panic!("a decision card");
    };
    assert_eq!(options.len(), 1);
    assert_eq!(
        (options[0].id.as_str(), options[0].label.as_str()),
        ("merge", "Merge 3 pull requests")
    );
    for text in [
        "Add one · pull request #1",
        "Add three · pull request #4",
        &one.head[..12],
        &two.head[..12],
        &base[..12],
        "Add &lt;clash&gt;: its changes conflict with the tasks above in shared.txt",
        "crewdeck stops at the first pull request that cannot be merged",
    ] {
        assert!(card.body_html.contains(text), "{text}: {}", card.body_html);
    }
    assert_eq!(requests.gh.commands("merge"), 0);
    let combined = shelf
        .fixture
        .read(|reader| reader.merge_batch_on_card(card.id))
        .expect("batch")
        .change
        .head;
    let combined_tree = git_output(&shelf.repo, &["rev-parse", &format!("{combined}^{{tree}}")]);

    requests.gh.set("baseMovingAnswers", Value::from(1));
    answer(&shelf.fixture, &card, "merge").await;
    shelf.wait_for_done(&[&one, &two, &three]).await;
    shelf.fixture.wait_for_assistant_empty().await;

    assert_eq!(
        requests.squashed_since(&base),
        "Add one\nAdd two\nAdd three"
    );
    assert_eq!(
        git_output(&requests.origin(), &["rev-parse", "main^{tree}"]),
        combined_tree
    );
    assert_eq!(requests.gh.commands("merge"), 4, "one was asked for again");
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    assert_eq!(batch_refs(shelf), "");
    assert_eq!(shelf.main(), base, "the own checkout is unchanged");
    assert_eq!(requests.state_of(clash.id), TaskState::Waiting);
    assert!(requests.own_card(clash.id).is_some());
    assert!(!two.worktree.exists());
    assert!(requests.notes("main has other changes too").is_empty());
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_refusal_stops_the_rest_and_a_note_counts_what_merged() {
    let (requests, one, two) = Requests::pair().await;
    let three = requests
        .shelf
        .finished("Add three", "three.txt", "three\n")
        .await;
    requests.gh.set("refusedMerges", json!([2]));
    let base = requests.target();
    let running = requests.settled(&[&one, &two, &three], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("1 of 3 pull requests merged").await;
    for text in [
        format!("Merged: {}.", one.key),
        format!("{}: GitHub refused the merge", two.key),
        format!("Not tried after that: {}.", three.key),
    ] {
        assert!(note.body_html.contains(&text), "{text}: {}", note.body_html);
    }
    assert_eq!(note.task_id, two.id);
    let told = wait_for_prompt(&shelf.fixture, "crewdeck merged 1 of 3 pull requests").await;
    assert!(told.contains(&format!("Reason: {}: ", two.key)), "{told}");

    assert_eq!(requests.squashed_since(&base), "Add one");
    assert_eq!(requests.state_of(one.id), TaskState::Done);
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Refused);
    let next = shelf.wait_for_batch_card().await;
    assert_eq!(next.together, [two.id, three.id]);
    for left in [&two, &three] {
        let own = requests.own_card(left.id).expect("own card");
        assert!(own.offers("merge"), "{own:?}");
    }
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_that_moved_before_the_press_merges_nothing() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    push_foreign_work(requests);
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("0 of 2 pull requests merged").await;
    assert!(
        note.body_html.contains("Nothing was merged.")
            && note
                .body_html
                .contains("main on GitHub moved after the card was shown"),
        "{}",
        note.body_html
    );
    assert_eq!(requests.gh.commands("merge"), 0);
    let next = shelf.wait_for_batch_card().await;
    assert_ne!(next.id, card.id);
    answer(&shelf.fixture, &next, "merge").await;
    shelf.wait_for_done(&[&one, &two]).await;
    assert_eq!(
        requests.files_on_target(),
        "README.md\nforeign.txt\none.txt\ntwo.txt"
    );
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreign_change_between_two_merges_is_named_at_the_end() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests
        .gh
        .set("foreignChangeAfterMerge", Value::from(true));
    answer(&shelf.fixture, &card, "merge").await;
    shelf.wait_for_done(&[&one, &two]).await;
    let note = requests.wait_for_note("main has other changes too").await;
    assert!(
        note.body_html.contains(&format!(
            "All 2 pull requests are merged: {} and {}.",
            one.key, two.key
        )),
        "{}",
        note.body_html
    );
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn required_checks_run_on_the_combined_commit_and_a_foreign_change_ends_their_word() {
    let (requests, one, two) = Requests::pair().await;
    add_check(&requests.shelf, "git --version").await;
    let again = settle("done", &[&one, &two]);
    let running = requests
        .settled(&[&one, &two], &[again.clone(), again])
        .await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    assert!(
        card.body_html
            .contains("<code>git --version</code> passed in "),
        "{}",
        card.body_html
    );
    requests
        .gh
        .set("foreignChangeAfterMerge", Value::from(true));
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("1 of 2 pull requests merged").await;
    assert!(
        note.body_html
            .contains("the required checks of the combined commit no longer count"),
        "{}",
        note.body_html
    );
    assert_eq!(requests.gh.commands("merge"), 1);
    assert_eq!(requests.state_of(two.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn required_checks_let_every_pull_request_of_the_card_merge() {
    let (requests, one, two) = Requests::pair().await;
    add_check(&requests.shelf, "git --version").await;
    let again = settle("done", &[&one, &two]);
    let base = requests.target();
    let running = requests
        .settled(&[&one, &two], &[again.clone(), again])
        .await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    answer(&shelf.fixture, &card, "merge").await;
    shelf.wait_for_done(&[&one, &two]).await;
    assert_eq!(requests.squashed_since(&base), "Add one\nAdd two");
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pull_requests_that_do_not_pass_together_offer_no_merge() {
    let (requests, one, two) = Requests::pair().await;
    std::fs::write(requests.shelf.repo.join(".git/info/exclude"), "check.sh\n").expect("exclude");
    let script = requests.shelf.fixture.dir.path().join("not-both.js");
    std::fs::write(
        &script,
        "const fs = require('fs'); process.exit(fs.existsSync('one.txt') && fs.existsSync('two.txt') ? 1 : 0);",
    )
    .expect("script");
    add_check(
        &requests.shelf,
        &format!("node '{}'", script.display().to_string().replace('\\', "/")),
    )
    .await;
    let again = settle("done", &[&one, &two]);
    let running = requests
        .settled(&[&one, &two], &[again.clone(), again])
        .await;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    assert_eq!(card.title, "These 2 tasks do not pass together");
    assert!(card.offers("check-again") && !card.offers("merge"));
    assert!(
        card.body_html.contains("so they cannot merge together"),
        "{}",
        card.body_html
    );
    for done in [&one, &two] {
        assert!(
            running
                .requests
                .own_card(done.id)
                .is_some_and(|card| card.offers("merge"))
        );
    }
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repository_that_wants_current_branches_gets_no_shared_card_and_says_why_once() {
    for (rules, reason) in [
        (
            strict_ruleset(),
            "only when its branch is up to date with main",
        ),
        (hidden_protection(), "GitHub does not show your account"),
    ] {
        let (mut requests, one, two) = Requests::pair().await;
        requests.gh.set("rules", rules);
        requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
        let running = requests.settled(&[&one, &two], &[]).await;
        let requests = &running.requests;
        let note = requests.wait_for_note(NO_SHARED_CARD).await;
        assert!(note.body_html.contains(reason), "{}", note.body_html);
        requests.two_more_looks().await;
        assert_eq!(requests.notes(NO_SHARED_CARD).len(), 1);
        assert!(running.shelf().batch_cards().is_empty());
        for done in [&one, &two] {
            assert!(
                requests
                    .own_card(done.id)
                    .is_some_and(|card| card.offers("merge"))
            );
        }
        running.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_branch_that_may_merge_proves_that_branches_may_be_old() {
    let (requests, one, two) = Requests::pair().await;
    requests.gh.set("rules", hidden_protection());
    push_foreign_work(&requests);
    let running = requests.settled(&[&one, &two], &[]).await;
    let card = running.shelf().wait_for_batch_card().await;
    assert!(card.offers("merge"));
    running.stop().await;
}

async fn quit_after_the_first_merge(
    running: Running,
    base: &str,
    card: &Card,
    one: &Finished,
    two: &Finished,
) -> Requests {
    running.requests.merge_slowly();
    answer(&running.shelf().fixture, card, "merge").await;
    running
        .shelf()
        .fixture
        .wait_through_steps(
            || running.requests.squashed_since(base) == "Add one",
            "the first merge",
        )
        .await;
    let requests = running.quit().await;
    assert_eq!(requests.squashed_since(base), "Add one");
    assert_eq!(requests.state_of(one.id), TaskState::Done);
    assert_eq!(requests.state_of(two.id), TaskState::Waiting);
    requests.gh.set("mergeMode", Value::from("merges"));
    requests
}

async fn both_merge_once(
    running: Running,
    base: &str,
    card: &Card,
    one: &Finished,
    two: &Finished,
) {
    let shelf = running.shelf();
    shelf.wait_for_done(&[one, two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(
        running.requests.squashed_since(base),
        "Add one\nAdd two",
        "each is merged once"
    );
    assert_eq!(running.requests.gh.commands("merge"), 2);
    assert_eq!(batch_state(&shelf.fixture, card), BatchState::Landed);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quitting_between_two_merges_waits_for_no_more_and_the_next_start_goes_on() {
    let (requests, one, two) = Requests::pair().await;
    let base = requests.target();
    let running = requests.settled(&[&one, &two], &[]).await;
    let card = running.shelf().wait_for_batch_card().await;
    let requests = quit_after_the_first_merge(running, &base, &card, &one, &two).await;
    requests.shelf.script(&[]);
    let running = requests.start().await;
    both_merge_once(running, &base, &card, &one, &two).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_press_outlives_more_quits_than_a_message_has_delivery_attempts() {
    let requests = Requests::new(CareLevel::Quick).await;
    let mut tasks = Vec::new();
    for number in 0..=MAX_TURN_ATTEMPTS {
        let done = requests
            .shelf
            .finished(
                &format!("Add {number}"),
                &format!("{number}.txt"),
                &format!("{number}\n"),
            )
            .await;
        tasks.push(done);
    }
    let all = tasks.iter().collect::<Vec<_>>();
    let base = requests.target();
    requests.merge_slowly();
    let mut running = requests.settled(&all, &[]).await;
    let card = running.shelf().wait_for_batch_card().await;
    assert_eq!(card.together.len(), all.len());
    answer(&running.shelf().fixture, &card, "merge").await;

    let mut merged = Vec::new();
    for number in 0..MAX_TURN_ATTEMPTS {
        merged.push(format!("Add {number}"));
        running
            .shelf()
            .fixture
            .wait_through_steps(
                || running.requests.squashed_since(&base) == merged.join("\n"),
                "the next merge",
            )
            .await;
        let requests = running.quit().await;
        assert_eq!(requests.squashed_since(&base), merged.join("\n"));
        assert_eq!(
            batch_state(&requests.shelf.fixture, &card),
            BatchState::Open
        );
        requests.shelf.script(&[]);
        running = requests.start().await;
    }

    running.shelf().wait_for_done(&all).await;
    running.shelf().fixture.wait_for_assistant_empty().await;
    assert_eq!(running.requests.gh.commands("merge"), all.len());
    assert_eq!(
        batch_state(&running.shelf().fixture, &card),
        BatchState::Landed
    );
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_look_at_the_next_start_leaves_a_pressed_card_with_required_checks_alone() {
    let (requests, one, two) = Requests::pair().await;
    let clash = requests
        .shelf
        .finished("Add clash", "one.txt", "clash\n")
        .await;
    let broken = requests.shelf.signal("broken");
    let script = requests.shelf.signal("check.js");
    std::fs::write(
        &script,
        format!(
            "process.exit(require('fs').existsSync({}) ? 1 : 0);",
            json!(broken)
        ),
    )
    .expect("script");
    add_check(
        &requests.shelf,
        &format!("node '{}'", script.display().to_string().replace('\\', "/")),
    )
    .await;
    let base = requests.target();
    let again = settle("done", &[&one, &two, &clash]);
    let running = requests
        .settled(
            &[&one, &two, &clash],
            &[again.clone(), again.clone(), again],
        )
        .await;
    let shown = || {
        running
            .shelf()
            .open_batch_card()
            .filter(|card| card.body_html.contains("Add clash"))
    };
    running
        .shelf()
        .fixture
        .wait_through_steps(|| shown().is_some(), "the shared card for all the tasks")
        .await;
    let card = shown().expect("shared card");
    let requests = quit_after_the_first_merge(running, &base, &card, &one, &two).await;

    requests.shelf.give_signal("broken");
    let mut down = base_script("assistant-session", &json!([]));
    for call in ["sessionNew", "sessionLoad"] {
        down[call]["error"] = json!({"code":-32603,"message":"service unavailable"});
    }
    requests.shelf.fixture.replace_assistant_script(&down);
    let looked = requests.gh.commands("view");
    let running = requests.start().await;
    wait_until(
        || running.requests.gh.commands("view") > looked,
        "a look at the open pull requests before the answer is handled",
    )
    .await;
    running.shelf().script(&[]);
    both_merge_once(running, &base, &card, &one, &two).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_that_moves_under_the_first_merge_merges_nothing() {
    let (requests, one, two) = Requests::pair().await;
    let base = requests.target();
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests.gh.set("movedUnderMerges", json!([1]));
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("0 of 2 pull requests merged").await;
    assert!(
        note.body_html
            .contains("main on GitHub moved after the card was shown"),
        "{}",
        note.body_html
    );
    assert_eq!(requests.squashed_since(&base), "foreign work");
    assert_eq!(requests.gh.commands("merge"), 1);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_that_moves_under_a_later_merge_ends_the_word_of_the_required_checks() {
    let (requests, one, two) = Requests::pair().await;
    add_check(&requests.shelf, "git --version").await;
    let again = settle("done", &[&one, &two]);
    let base = requests.target();
    let running = requests
        .settled(&[&one, &two], &[again.clone(), again])
        .await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests.gh.set("movedUnderMerges", json!([2]));
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("1 of 2 pull requests merged").await;
    assert!(
        note.body_html
            .contains("the required checks of the combined commit no longer count"),
        "{}",
        note.body_html
    );
    assert_eq!(requests.squashed_since(&base), "Add one\nforeign work");
    assert_eq!(requests.gh.commands("merge"), 2);
    assert_eq!(requests.state_of(two.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_shared_card_looks_at_every_pull_request_before_it_merges_one() {
    let (requests, one, two) = Requests::pair().await;
    let three = requests
        .shelf
        .finished("Add three", "three.txt", "three\n")
        .await;
    requests.gh.set("refusedMerges", json!([2]));
    let base = requests.target();
    let running = requests.settled(&[&one, &two, &three], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    answer(&shelf.fixture, &card, "merge").await;
    requests.wait_for_note("1 of 3 pull requests merged").await;
    let next = shelf.wait_for_batch_card().await;
    assert_eq!(next.together, [two.id, three.id]);

    requests.gh.set("refusedMerges", json!([]));
    requests.set_pr(2, "isDraft", Value::from(true));
    let sent = requests.gh.commands("merge");
    answer(&shelf.fixture, &next, "merge").await;
    let note = requests.wait_for_note("0 of 2 pull requests merged").await;
    assert!(
        note.body_html.contains(&format!("{}: ", three.key)),
        "{}",
        note.body_html
    );
    assert_eq!(requests.gh.commands("merge"), sent);
    assert_eq!(requests.squashed_since(&base), "Add one");
    assert_eq!(requests.state_of(two.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_task_that_stays_open_is_named_when_a_settle_finished_the_shared_card() {
    let (requests, one, two) = Requests::pair().await;
    let base = requests.target();
    let settle_one = after_signal(&requests.shelf, "pressed", settle("done", &[&one]));
    let running = requests.settled(&[&one, &two], &[settle_one]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    shelf.fixture.post_user("settle the first one again").await;
    requests.merge_slowly();
    answer(&shelf.fixture, &card, "merge").await;
    shelf.give_signal("pressed");
    requests
        .shelf
        .fixture
        .wait_through_steps(
            || requests.squashed_since(&base) == "Add one\nAdd two",
            "both merges",
        )
        .await;
    std::fs::write(two.worktree.join("draft.txt"), "draft\n").expect("uncommitted file");
    let told = wait_for_prompt(&shelf.fixture, "it could not finish every task").await;
    assert!(told.contains(&format!("- {}: ", two.key)), "{told}");
    assert!(!told.contains(&format!("- {}: ", one.key)), "{told}");
    assert_eq!(
        settle_results(&shelf.fixture)[2]["finishedByPullRequest"],
        Value::from(true)
    );
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Landed);
    assert_eq!(requests.state_of(one.id), TaskState::Done);
    assert_eq!(requests.state_of(two.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_closed_between_two_merges_is_named_once_in_the_note() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests.merge_slowly();
    answer(&shelf.fixture, &card, "merge").await;
    shelf
        .fixture
        .wait_through_steps(
            || requests.gh.state()["prs"][0]["state"] == "MERGED",
            "the first merge",
        )
        .await;
    requests.set_pr(1, "state", Value::from("CLOSED"));
    let note = requests.wait_for_note("1 of 2 pull requests merged").await;
    assert!(
        note.body_html.contains(&format!(
            "<p>{}: The pull request was closed on GitHub without merging.",
            two.key
        )),
        "{}",
        note.body_html
    );
    assert_eq!(requests.gh.commands("merge"), 1);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_without_its_folder_leaves_the_shared_card_to_the_others() {
    let (mut requests, one, two) = Requests::pair().await;
    let three = requests
        .shelf
        .finished("Add three", "three.txt", "three\n")
        .await;
    requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
    let running = requests.settled(&[&one, &two, &three], &[]).await;
    let shelf = running.shelf();
    let all = shelf.wait_for_batch_card().await;
    assert_eq!(all.together, [one.id, two.id, three.id]);

    std::fs::remove_dir_all(&three.worktree).expect("remove the folder");
    let pair = || {
        shelf
            .open_batch_card()
            .filter(|card| card.together == [one.id, two.id])
    };
    shelf
        .fixture
        .wait_through_steps(|| pair().is_some(), "a card for the other two")
        .await;
    let card = pair().expect("shared card");
    assert!(card.offers("merge"));
    assert_eq!(batch_state(&shelf.fixture, &all), BatchState::Replaced);

    std::fs::remove_dir_all(&two.worktree).expect("remove the folder");
    shelf
        .fixture
        .wait_through_steps(
            || shelf.open_batch_card().is_none(),
            "the shared card of one task to go away",
        )
        .await;
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Replaced);
    shelf
        .fixture
        .wait_through_steps(
            || batch_refs(shelf).is_empty(),
            "the combined commit to be let go",
        )
        .await;
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_target_that_cannot_be_fetched_leaves_the_other_targets_their_shared_card() {
    let (mut requests, one, two) = Requests::pair().await;
    let shelf = &requests.shelf;
    let three = shelf.finished("Add three", "three.txt", "three\n").await;
    let four = shelf.finished("Add four", "four.txt", "four\n").await;
    requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
    let running = requests.settled(&[&one, &two, &three, &four], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    shelf.wait_for_batch_card().await;

    for index in [0, 1] {
        requests.set_pr(index, "baseRefName", Value::from("absent"));
    }
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .open_batch_card()
                    .is_some_and(|card| card.together == [three.id, four.id])
            },
            "a card for the target that can be fetched",
        )
        .await;
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merged_task_that_stays_open_is_named_when_the_next_merge_is_refused() {
    let (requests, one, two) = Requests::pair().await;
    requests.gh.set("refusedMerges", json!([2]));
    let base = requests.target();
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests.merge_slowly();
    answer(&shelf.fixture, &card, "merge").await;
    shelf
        .fixture
        .wait_through_steps(
            || requests.squashed_since(&base) == "Add one",
            "the first merge",
        )
        .await;
    std::fs::write(one.worktree.join("draft.txt"), "draft\n").expect("uncommitted file");
    let told = wait_for_prompt(&shelf.fixture, "crewdeck merged 1 of 2 pull requests").await;
    assert!(told.contains(&format!("- {}: ", one.key)), "{told}");
    assert_eq!(requests.state_of(one.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_merge_whose_answer_is_lost_stops_the_rest_and_is_not_sent_again() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    requests.gh.set("mergeMode", Value::from("answerIsLost"));
    answer(&shelf.fixture, &card, "merge").await;
    let note = requests.wait_for_note("0 of 2 pull requests merged").await;
    assert!(
        note.body_html.contains("will not send the merge again"),
        "{}",
        note.body_html
    );
    assert_eq!(requests.gh.commands("merge"), 1);
    assert!(
        requests
            .own_card(two.id)
            .is_some_and(|card| card.offers("merge"))
    );
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_task_discarded_on_its_own_card_first_is_never_merged() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    let own = running.requests.own_card(two.id).expect("own card");
    let store = &shelf.fixture.store;
    store
        .writer()
        .answer_decision(own.id, "discard", None)
        .await
        .expect("discard");
    let pressed = store.writer().answer_decision(card.id, "merge", None).await;
    shelf.wait_for_done(&[&two]).await;
    shelf.fixture.wait_for_assistant_empty().await;
    assert_eq!(running.requests.gh.commands("merge"), 0);
    if pressed.is_ok() {
        assert_eq!(
            running.requests.notes("0 of 2 pull requests merged").len(),
            1
        );
    }
    assert_eq!(running.requests.state_of(one.id), TaskState::Waiting);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_on_the_shared_card_reaches_the_assistant_with_every_merged_task() {
    let (requests, one, two) = Requests::pair().await;
    let running = requests.settled(&[&one, &two], &[]).await;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    answer_with_note(
        &shelf.fixture,
        &card,
        "merge",
        Some("then start the next one"),
    )
    .await;
    let told = wait_for_prompt(&shelf.fixture, "crewdeck merged all their pull requests").await;
    assert!(told.contains("then start the next one"), "{told}");
    for done in [&one, &two] {
        assert!(told.contains(&format!("- {} ", done.key)), "{told}");
    }
    running.stop().await;
}

#[test]
fn default_care_reviews_the_combined_pull_requests_first() {
    run_with_three_quarters_of_the_stack(async {
        let requests = Requests::new(CareLevel::Default).await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        install_crew_script(
            &requests.shelf.fixture,
            &json!([immediate_turn()]),
            "sonnet",
            &json!([reviewer_turn("looksGood", "they fit", &json!([]))]),
            &["swe-2-1-medium", "sonnet"],
        );
        requests.shelf.script(&[settle("done", &[&one, &two])]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        let card = requests.shelf.wait_for_batch_card().await;
        assert!(
            card.body_html
                .starts_with("<p>Review: looks good · sonnet on Devin"),
            "{}",
            card.body_html
        );
        let told = wait_for_prompt(
            &requests.shelf.fixture,
            "joined into one commit, not at the task named above",
        )
        .await;
        assert!(told.contains("offers to merge them together"), "{told}");
        assert!(
            received_prompts(&crate::support::read_log_lines(
                &requests.shelf.fixture.crew_log
            ))
            .iter()
            .any(|prompt| prompt.contains("2 finished tasks of one project"))
        );
        answer(&requests.shelf.fixture, &card, "merge").await;
        requests.shelf.wait_for_done(&[&one, &two]).await;
        requests.shelf.fixture.wait_for_assistant_empty().await;
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn looking_again_never_starts_a_second_review_by_itself() {
    run_with_three_quarters_of_the_stack(async {
        let mut requests = Requests::new(CareLevel::Default).await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
        install_crew_script(
            &requests.shelf.fixture,
            &json!([immediate_turn()]),
            "sonnet",
            &json!([immediate_turn(), immediate_turn(), immediate_turn()]),
            &["swe-2-1-medium", "sonnet"],
        );
        requests.shelf.script(&[settle("done", &[&one, &two])]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        let asked = || {
            let events = requests
                .shelf
                .fixture
                .read(|reader| reader.events(one.id).map(Some))
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            events
                .iter()
                .filter(|event| matches!(event.kind, TaskEventKind::ReviewRequested { .. }))
                .count()
        };
        requests
            .shelf
            .fixture
            .wait_through_steps(|| asked() > 0, "the combined review")
            .await;
        requests.shelf.fixture.wait_for_assistant_empty().await;
        tokio::time::sleep(Duration::from_secs(4)).await;
        let settled = asked();
        requests.two_more_looks().await;
        assert_eq!(asked(), settled);
        assert!(requests.shelf.batch_cards().is_empty());
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn a_foreign_merge_withdraws_the_reviewed_card_and_only_news_starts_a_new_review() {
    run_with_three_quarters_of_the_stack(async {
        let requests = Requests::under_timed_review().await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        requests.shelf.script(&[
            settle("done", &[&one, &two]),
            immediate_turn(),
            settle("done", &[&one]),
        ]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        let card = requests.shelf.wait_for_batch_card().await;
        wait_for_prompt(
            &requests.shelf.fixture,
            "joined into one commit, not at the task named above",
        )
        .await;
        requests.shelf.fixture.wait_for_assistant_empty().await;
        assert_eq!(requests.combined_reviews(&one), 1);

        push_foreign_work(&requests);
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || batch_state(&requests.shelf.fixture, &card) == BatchState::Replaced,
                "the outdated card to be withdrawn",
            )
            .await;
        requests.two_more_looks().await;
        assert_eq!(requests.combined_reviews(&one), 1);
        assert!(requests.shelf.open_batch_card().is_none());
        requests.assert_own_cards_offer_merge(&[&one, &two]);

        requests.shelf.fixture.post_user("settle one again").await;
        let next = requests.shelf.wait_for_batch_card().await;
        assert_ne!(next.id, card.id);
        assert_eq!(next.together, [one.id, two.id]);
        assert!(
            next.body_html.contains(&requests.target()[..12]),
            "{}",
            next.body_html
        );
        assert_eq!(requests.combined_reviews(&one), 2);
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn pull_requests_that_become_ready_after_the_settle_are_reviewed_once_and_offered() {
    run_with_three_quarters_of_the_stack(async {
        let requests = Requests::under_timed_review().await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        requests
            .gh
            .set("checkTemplate", host_check("IN_PROGRESS", ""));
        requests.shelf.script(&[settle("done", &[&one, &two])]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || settle_results(&requests.shelf.fixture).len() == 2,
                "the settles",
            )
            .await;
        requests.two_more_looks().await;
        for done in [&one, &two] {
            requests.assert_own_card_waits(done);
        }
        assert_eq!(requests.combined_reviews(&one), 0);

        for index in [0, 1] {
            requests.set_pr(
                index,
                "statusCheckRollup",
                host_check("COMPLETED", "SUCCESS"),
            );
        }
        let card = requests.shelf.wait_for_batch_card().await;
        assert_eq!(card.together, [one.id, two.id]);
        assert_eq!(requests.combined_reviews(&one), 1);
        wait_for_prompt(
            &requests.shelf.fixture,
            "joined into one commit, not at the task named above",
        )
        .await;
        requests.shelf.fixture.wait_for_assistant_empty().await;

        let requests = Running {
            requests,
            assistant,
            crew,
        }
        .quit()
        .await;
        push_foreign_work(&requests);
        requests.shelf.script(&[]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || batch_state(&requests.shelf.fixture, &card) == BatchState::Replaced,
                "the outdated card to be withdrawn",
            )
            .await;
        requests.two_more_looks().await;
        assert_eq!(requests.combined_reviews(&one), 1);
        assert!(requests.shelf.open_batch_card().is_none());
        requests.assert_own_cards_offer_merge(&[&one, &two]);
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn a_merge_batches_the_others_only_after_their_checks_pass_for_the_new_target() {
    run_with_three_quarters_of_the_stack(async {
        let mut requests = Requests::under_timed_review().await;
        requests.shelf.fixture.pull_request_poll = Duration::from_secs(3600);
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        let three = requests
            .shelf
            .finished("Add three", "three.txt", "three\n")
            .await;
        let hold = requests.shelf.signal("hold");
        let script = requests.shelf.signal("check.js");
        std::fs::write(
            &script,
            format!(
                "const wait = () => {{ if (require('fs').existsSync({})) setTimeout(wait, 20); }}; wait();",
                json!(hold)
            ),
        )
        .expect("script");
        add_check(
            &requests.shelf,
            &format!("node '{}'", script.display().to_string().replace('\\', "/")),
        )
        .await;
        let turns = vec![settle("done", &[&one, &two, &three]); 4];
        requests.shelf.script(&turns);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        let all = || {
            requests
                .shelf
                .open_batch_card()
                .filter(|open| open.together == [one.id, two.id, three.id])
        };
        requests
            .shelf
            .fixture
            .wait_through_steps(|| all().is_some(), "one card for all three")
            .await;
        let card = all().expect("card for all three");
        requests.shelf.fixture.wait_for_assistant_empty().await;
        while settle_results(&requests.shelf.fixture).len() < turns.len() * 3 {
            requests.shelf.fixture.post_user("settle them again").await;
            requests.shelf.fixture.wait_for_assistant_empty().await;
        }
        let batches = requests.batches_with(&two);

        let own = requests.own_card(one.id).expect("own card");
        answer(&requests.shelf.fixture, &own, "merge").await;
        requests.shelf.wait_for_done(&[&one]).await;
        requests.shelf.fixture.wait_for_assistant_empty().await;
        assert_eq!(requests.batches_with(&two), batches);
        assert_eq!(
            batch_state(&requests.shelf.fixture, &card),
            BatchState::Replaced
        );

        let mut requests = Running {
            requests,
            assistant,
            crew,
        }
        .quit()
        .await;
        let reviews = requests.combined_reviews(&two);
        requests.shelf.give_signal("hold");
        requests.shelf.script(&[]);
        requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.two_more_looks().await;
        for done in [&two, &three] {
            requests.assert_own_card_waits(done);
        }
        assert_eq!(requests.batches_with(&two), batches);
        assert_eq!(requests.combined_reviews(&two), reviews);

        std::fs::remove_file(&hold).expect("let the checks end");
        let next = requests.shelf.wait_for_batch_card().await;
        assert_eq!(next.together, [two.id, three.id]);
        requests.two_more_looks().await;
        assert_eq!(
            requests.shelf.open_batch_card().map(|open| open.id),
            Some(next.id)
        );
        assert_eq!(requests.batches_with(&two), batches + 1);
        assert_eq!(requests.combined_reviews(&two), reviews + 1);
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn a_third_pull_request_that_becomes_ready_later_joins_the_shared_card() {
    run_with_three_quarters_of_the_stack(async {
        let requests = Requests::under_timed_review().await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        let three = requests
            .shelf
            .finished("Add three", "three.txt", "three\n")
            .await;
        requests.shelf.script(&[
            settle("done", &[&one, &two]),
            immediate_turn(),
            settle("done", &[&three]),
        ]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle two").await;
        let card = requests.shelf.wait_for_batch_card().await;
        assert_eq!(card.together, [one.id, two.id]);
        wait_for_prompt(
            &requests.shelf.fixture,
            "joined into one commit, not at the task named above",
        )
        .await;
        requests.shelf.fixture.wait_for_assistant_empty().await;

        requests
            .gh
            .set("checkTemplate", host_check("IN_PROGRESS", ""));
        requests.shelf.fixture.post_user("settle the third").await;
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || settle_results(&requests.shelf.fixture).len() == 3,
                "the third settle",
            )
            .await;
        requests.two_more_looks().await;
        requests.assert_own_card_waits(&three);
        assert_eq!(
            requests.shelf.open_batch_card().map(|open| open.id),
            Some(card.id)
        );
        assert_eq!(requests.combined_reviews(&one), 1);

        requests.set_pr(2, "statusCheckRollup", host_check("COMPLETED", "SUCCESS"));
        let joined = || {
            requests
                .shelf
                .open_batch_card()
                .filter(|open| open.together == [one.id, two.id, three.id])
        };
        requests
            .shelf
            .fixture
            .wait_through_steps(|| joined().is_some(), "one card for all three")
            .await;
        let all = joined().expect("card for all three");
        assert_eq!(
            batch_state(&requests.shelf.fixture, &card),
            BatchState::Replaced
        );
        assert_eq!(requests.combined_reviews(&one), 2);

        push_foreign_work(&requests);
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || batch_state(&requests.shelf.fixture, &all) == BatchState::Replaced,
                "the outdated card to be withdrawn",
            )
            .await;
        requests.two_more_looks().await;
        assert_eq!(requests.combined_reviews(&one), 2);
        assert!(requests.shelf.open_batch_card().is_none());
        requests.assert_own_cards_offer_merge(&[&one, &two, &three]);
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[test]
fn a_review_that_ends_after_a_foreign_merge_starts_no_other_review() {
    run_with_three_quarters_of_the_stack(async {
        let requests = Requests::new(CareLevel::Default).await;
        let one = requests.shelf.finished("Add one", "one.txt", "one\n").await;
        let two = requests.shelf.finished("Add two", "two.txt", "two\n").await;
        let review = reviewer_turn("looksGood", "they fit", &json!([]));
        install_crew_script(
            &requests.shelf.fixture,
            &json!([immediate_turn()]),
            "sonnet",
            &json!([after_signal(&requests.shelf, "report", review)]),
            &["swe-2-1-medium", "sonnet"],
        );
        requests.shelf.script(&[
            settle("done", &[&one, &two]),
            immediate_turn(),
            settle("done", &[&one]),
        ]);
        let (assistant, crew) = requests.shelf.fixture.start_with_nested_crew_state().await;
        requests.shelf.fixture.post_user("settle them").await;
        requests
            .shelf
            .fixture
            .wait_through_steps(
                || requests.combined_reviews(&one) == 1,
                "the combined review",
            )
            .await;

        push_foreign_work(&requests);
        requests.shelf.give_signal("report");
        wait_for_prompt(
            &requests.shelf.fixture,
            "joined into one commit, not at the task named above",
        )
        .await;
        requests.shelf.fixture.wait_for_assistant_empty().await;
        assert_eq!(requests.combined_reviews(&one), 1);
        assert!(requests.shelf.batch_cards().is_empty());
        let project_id = requests.shelf.fixture.project.id;
        let open = requests
            .shelf
            .fixture
            .read(|reader| reader.open_merge_batches(project_id));
        assert!(open.is_empty(), "{open:?}");
        requests.assert_own_cards_offer_merge(&[&one, &two]);

        requests.shelf.fixture.post_user("settle one again").await;
        requests.shelf.wait_for_batch_card().await;
        assert_eq!(requests.combined_reviews(&one), 2);
        requests.shelf.fixture.stop(assistant, crew).await;
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_that_goes_to_another_target_leaves_the_shared_card() {
    let (mut requests, one, two) = Requests::pair().await;
    let three = requests
        .shelf
        .finished("Add three", "three.txt", "three\n")
        .await;
    requests.shelf.fixture.pull_request_poll = Duration::from_millis(200);
    run_git(&requests.origin(), &["branch", "release", "main"]);
    let running = requests.settled(&[&one, &two, &three], &[]).await;
    let requests = &running.requests;
    let shelf = running.shelf();
    let card = shelf.wait_for_batch_card().await;
    assert_eq!(card.together, [one.id, two.id, three.id]);

    requests.gh.set_pr("baseRefName", Value::from("release"));
    shelf
        .fixture
        .wait_through_steps(
            || {
                shelf
                    .batch_cards()
                    .iter()
                    .any(|card| is_open(card) && card.together == [two.id, three.id])
            },
            "a card for the pull requests that still share a target",
        )
        .await;
    assert_eq!(batch_state(&shelf.fixture, &card), BatchState::Replaced);
    let own = requests.own_card(one.id).expect("own card");
    assert!(own.body_html.contains("release"), "{}", own.body_html);
    assert_eq!(requests.gh.commands("merge"), 0);
    running.stop().await;
}

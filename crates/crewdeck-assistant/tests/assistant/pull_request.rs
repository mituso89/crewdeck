use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crewdeck_acp::AcpRuntime;
use crewdeck_assistant::Assistant;
use crewdeck_crew::CrewSupervisor;
use crewdeck_forge::Forge;
use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_store::{LocalMergeDetails, NewTicketWrite, TaskTicket, TicketPlace, TicketStart};
use crewdeck_types::{
    AgentKind, Card, CardShape, CareLevel, FinishMode, SavedStart, SessionRole, Task,
    TaskEventKind, TaskId, TaskState, TicketSettings, TicketWriteId, TicketWriteKind,
    WorkerLocation,
};
use serde_json::{Value, json};

use crate::azure_tickets::{FakeTickets, PROJECT};
use crate::finish::{
    answer, answer_with_note, cards, cloud_options, cloud_work_turn, create_spawn_turn,
    crew_commit_turn, events, kept_ref, quick_fixture, ref_exists, run_git, settle_turn, task,
    wait_for_merge_card, wait_until,
};
use crate::review::{
    claude_review_script, install_crew_script, reviewer_turn, wait_for_review_request,
};
use crate::support::{
    FakeGh, Fixture, base_script, git_output, immediate_turn, mcp_results, read_log_lines,
    received_prompts, run_with_three_quarters_of_the_stack,
};

const PR_URL: &str = "https://github.com/acme/demo/pull/1";

struct Started {
    fixture: Fixture,
    assistant: Assistant,
    crew: CrewSupervisor<AcpRuntime>,
    gh: FakeGh,
    task: Task,
    card: Card,
}

impl Started {
    fn repo(&self) -> PathBuf {
        self.fixture.dir.path().join("repo")
    }

    fn origin(&self) -> PathBuf {
        self.fixture.dir.path().join("origin.git")
    }

    fn branch(&self) -> String {
        format!("refs/heads/{}", Git::local_branch_name(self.task.id))
    }

    fn branch_on_origin(&self) -> String {
        format!("refs/heads/{}", Git::branch_name(self.task.id))
    }

    async fn wait_done(&self) {
        wait_until(
            || task(&self.fixture, self.task.id).state == TaskState::Done,
            "the task to finish",
        )
        .await;
    }

    fn worktree(&self) -> PathBuf {
        let worktrees = self.fixture.dir.path().join("worktrees");
        worktrees.join(self.task.id.to_string())
    }

    fn commit(&self, file: &str) -> String {
        let worktree = self.worktree();
        if !worktree.join(file).exists() {
            std::fs::write(worktree.join(file), "more\n").expect("write file");
        }
        run_git(&worktree, &["add", file]);
        run_git(
            &worktree,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-m",
                file,
            ],
        );
        git_output(&worktree, &["rev-parse", "HEAD"])
    }

    fn add_ignored_file(&self) -> PathBuf {
        std::fs::write(self.repo().join(".git/info/exclude"), ".env\n").expect("exclude");
        let file = self.worktree().join(".env");
        std::fs::write(&file, "TOKEN=local\n").expect("ignored file");
        file
    }

    async fn check_kept_for(&self, ignored: &Path, commit: &str) {
        self.wait_done().await;
        assert_eq!(
            std::fs::read_to_string(ignored).expect("ignored file"),
            "TOKEN=local\n"
        );
        assert!(ref_exists(&self.repo(), &self.branch()));
        assert!(self.has_kept(commit));
        let receipt = note(&self.fixture, self.task.id, "Merged:").expect("receipt");
        let worktree = self.worktree().display().to_string();
        for shown in [worktree.as_str(), "ignored files", "git worktree remove"] {
            assert!(
                receipt.body_html.contains(shown),
                "{shown}: {}",
                receipt.body_html
            );
        }
        assert!(
            !receipt.body_html.contains("were removed"),
            "{}",
            receipt.body_html
        );
    }

    fn open_card(&self) -> Card {
        let mut open = open_cards(&self.fixture, self.task.id);
        assert_eq!(open.len(), 1, "{open:?}");
        open.remove(0)
    }

    async fn wait_for_card_showing(&self, text: &str) -> Card {
        wait_until(
            || {
                open_cards(&self.fixture, self.task.id)
                    .iter()
                    .any(|card| card.body_html.contains(text))
            },
            text,
        )
        .await;
        self.open_card()
    }

    fn has_kept(&self, commit: &str) -> bool {
        let kept = kept_ref(self.task.id);
        git_output(&self.repo(), &["rev-list", &kept])
            .lines()
            .any(|line| line == commit)
    }

    async fn stop(self) {
        self.fixture.stop(self.assistant, self.crew).await;
    }
}

pub(crate) async fn set_mode(fixture: &Fixture, mode: FinishMode) {
    fixture
        .store
        .writer()
        .set_project_finish_mode(fixture.project.id, mode)
        .await
        .expect("finish mode");
}

async fn pull_request_fixture(assistant_turns: &Value) -> (Fixture, FakeGh) {
    let crew_turns = json!([crew_commit_turn(), immediate_turn(), immediate_turn()]);
    let mut fixture = quick_fixture(assistant_turns, &crew_turns).await;
    let gh = FakeGh::install(fixture.dir.path(), &fixture.dir.path().join("repo"));
    fixture.gh_search_path = Some(gh.search_path.clone());
    set_mode(&fixture, FinishMode::PullRequest).await;
    (fixture, gh)
}

async fn started(fixture: Fixture, gh: FakeGh) -> Started {
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let (task, card) = wait_for_merge_card(&fixture).await;
    Started {
        fixture,
        assistant,
        crew,
        gh,
        task,
        card,
    }
}

async fn start() -> Started {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    started(fixture, gh).await
}

async fn start_in_cloud(poll: Duration) -> Started {
    let (mut fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    fixture.pull_request_poll = poll;
    work_in_cloud(&fixture).await;
    started(fixture, gh).await
}

pub(crate) async fn work_in_cloud(fixture: &Fixture) {
    fixture
        .store
        .writer()
        .set_project_worker_location(fixture.project.id, WorkerLocation::Cloud)
        .await
        .expect("cloud location");
    let repo = fixture.dir.path().join("repo");
    run_git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.pushurl",
            "https://github.com/acme/refused.git",
        ],
    );
    let mut crew_script = base_script(
        "crew-session",
        &json!([cloud_work_turn(fixture), immediate_turn(), immediate_turn()]),
    );
    crew_script["configOptions"] = cloud_options();
    crew_script["configOptions"][0]["options"] = json!([{"value":"acme/demo","name":"acme/demo"}]);
    fixture.replace_crew_script(&crew_script);
}

pub(crate) fn note(fixture: &Fixture, task_id: TaskId, title: &str) -> Option<Card> {
    cards(fixture, task_id)
        .into_iter()
        .find(|card| card.title.starts_with(title) && card.shape == CardShape::Note)
}

fn option_ids(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn open_cards(fixture: &Fixture, task_id: TaskId) -> Vec<Card> {
    fixture.read(|reader| reader.open_decisions(task_id))
}

fn github_token_at_start(log: &Path) -> Vec<Value> {
    read_log_lines(log)
        .iter()
        .filter(|line| line["type"] == "start")
        .map(|line| line["env"]["GH_TOKEN"].clone())
        .collect()
}

fn settle_results(lines: &[Value]) -> Vec<Value> {
    mcp_results(lines, "settle_task")
}

#[tokio::test]
async fn finished_work_opens_a_pull_request_and_merges_only_after_the_press() {
    let started = start().await;
    let repo = started.repo();
    let head = git_output(&repo, &["rev-parse", &started.branch()]);
    let main = git_output(&repo, &["rev-parse", "refs/heads/main"]);
    assert_eq!(
        git_output(
            &started.origin(),
            &["rev-parse", &started.branch_on_origin()]
        ),
        head
    );
    assert_eq!(
        git_output(&started.origin(), &["rev-parse", "refs/heads/main"]),
        main
    );
    assert_eq!(option_ids(&started.card), ["merge", "discard"]);
    for shown in [PR_URL, head.as_str(), "<code>main</code>", "test: passed"] {
        assert!(
            started.card.body_html.contains(shown),
            "{shown}: {}",
            started.card.body_html
        );
    }
    assert_eq!(started.gh.commands("create"), 1);
    assert_eq!(started.gh.commands("merge"), 0);

    answer(&started.fixture, &started.card, "merge").await;
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 1);
    assert_eq!(
        git_output(&repo, &["rev-parse", "refs/heads/main"]),
        main,
        "the user's own checkout is unchanged"
    );
    assert!(!ref_exists(&repo, &started.branch()));
    assert_eq!(
        git_output(&repo, &["rev-parse", &kept_ref(started.task.id)]),
        head
    );
    let worktrees = started.fixture.dir.path().join("worktrees");
    assert!(!worktrees.join(started.task.id.to_string()).exists());
    let receipt = note(&started.fixture, started.task.id, "Merged").expect("receipt");
    assert!(receipt.body_html.contains(PR_URL), "{}", receipt.body_html);
    assert!(
        receipt.body_html.contains("pull to get the merged work"),
        "{}",
        receipt.body_html
    );
    assert!(!receipt.body_html.contains("<a "), "{}", receipt.body_html);
    assert!(
        saved_start(&started).is_none(),
        "merged work is not offered again"
    );
    started.stop().await;
}

fn saved_start(started: &Started) -> Option<SavedStart> {
    events(&started.fixture, started.task.id)
        .into_iter()
        .find_map(|event| match event.kind {
            TaskEventKind::LocalDiscarded {
                base,
                head,
                saved_head,
                ..
            } => Some(SavedStart {
                from_task_id: started.task.id,
                base,
                head,
                start: saved_head.expect("saved head"),
            }),
            _ => None,
        })
}

#[tokio::test]
async fn a_discarded_pull_request_task_starts_again_with_its_own_pull_request() {
    let started = start().await;
    let old_head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    answer(&started.fixture, &started.card, "discard").await;
    started.wait_done().await;

    let saved = saved_start(&started).expect("saved work");
    assert_eq!((saved.base.as_str(), &saved.start), ("main", &old_head));
    let store = &started.fixture.store;
    let (again, created) = store
        .writer()
        .start_task_again(saved.clone())
        .await
        .expect("start again");
    assert!(created);
    let worktrees = started.fixture.dir.path().join("worktrees");
    let worktree = Git::new(started.repo(), worktrees.clone())
        .create_worktree_from_saved(again.id, &saved)
        .await
        .expect("worktree from the saved work");
    let head = git_output(&worktree.path, &["rev-parse", "HEAD"]);
    let opened = Forge::new(Arc::clone(store), worktrees)
        .with_gh_search_path(started.gh.search_path.clone())
        .open_pr(again.id, &head)
        .await
        .expect("a second pull request");

    assert_eq!(opened.number, 2);
    assert_eq!(opened.branch, worktree.branch);
    let prs = started.gh.state()["prs"].clone();
    assert_eq!(prs[0]["state"], "OPEN");
    assert_eq!(prs[0]["headRefOid"], old_head.as_str());
    assert_ne!(prs[0]["headRefName"], prs[1]["headRefName"]);
    assert_eq!(started.gh.commands("merge"), 0);
    started.stop().await;
}

async fn quit_now(assistant: Assistant, crew: &CrewSupervisor<AcpRuntime>) {
    let began = std::time::Instant::now();
    assistant
        .finish(std::future::ready(()))
        .await
        .expect("assistant stop");
    crew.shutdown().await;
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "quit was held up"
    );
}

async fn quit_while_opening(hang: impl FnOnce(&Fixture, &FakeGh) -> PathBuf) {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn()
    ]))
    .await;
    let reached = hang(&fixture, &gh);
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    wait_until(
        || {
            std::fs::read_to_string(&reached)
                .is_ok_and(|text| text.contains("pull/1") || text.contains("pushing"))
        },
        "GitHub to be reached",
    )
    .await;
    quit_now(assistant, &crew).await;
    drop(crew);
    gh.set("createHangs", Value::from(false));
    let _ = std::fs::remove_file(fixture.dir.path().join("origin.git/hooks/pre-receive"));

    fixture.replace_assistant_script(&base_script(
        "assistant-session",
        &json!([settle_turn(), immediate_turn(), immediate_turn()]),
    ));
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("finish it").await;
    let (task, card) = wait_for_merge_card(&fixture).await;
    assert_eq!(gh.state()["prs"].as_array().map(Vec::len), Some(1));
    assert_eq!(gh.commands("merge"), 0);
    answer(&fixture, &card, "merge").await;
    wait_until(
        || crate::finish::task(&fixture, task.id).state == TaskState::Done,
        "the task to finish",
    )
    .await;
    assert_eq!(gh.commands("merge"), 1);
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn quitting_while_the_pull_request_is_created_leaves_one_pull_request() {
    quit_while_opening(|_, gh| {
        gh.set("createHangs", Value::from(true));
        gh.state.clone()
    })
    .await;
}

#[tokio::test]
async fn quitting_during_the_push_opens_one_pull_request_later() {
    quit_while_opening(|fixture, _| {
        let origin = fixture.dir.path().join("origin.git");
        let hook = origin.join("hooks/pre-receive");
        std::fs::create_dir_all(origin.join("hooks")).expect("hooks folder");
        std::fs::write(
            &hook,
            "#!/bin/sh\necho pushing > \"$GIT_DIR/reached\"\nsleep 20\n",
        )
        .expect("hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))
                .expect("hook mode");
        }
        origin.join("reached")
    })
    .await;
}

#[tokio::test]
async fn quitting_while_the_merge_is_sent_never_sends_it_again() {
    let mut started = start().await;
    started.gh.set("mergeMode", Value::from("mergesThenHangs"));
    answer(&started.fixture, &started.card, "merge").await;
    wait_until(
        || started.gh.state()["prs"][0]["state"] == "MERGED",
        "the merge to reach GitHub",
    )
    .await;
    started
        .assistant
        .finish(std::future::ready(()))
        .await
        .expect("assistant stop");
    started.crew.shutdown().await;

    let (assistant, crew) = started.fixture.start().await;
    started.assistant = assistant;
    started.crew = crew;
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn changing_the_setting_does_not_change_a_task_with_an_open_card() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    set_mode(&fixture, FinishMode::Land).await;
    let local = started(fixture, gh).await;
    assert_eq!(option_ids(&local.card)[0], "land");
    set_mode(&local.fixture, FinishMode::PullRequest).await;
    answer(&local.fixture, &local.card, "land").await;
    local.wait_done().await;
    assert!(
        events(&local.fixture, local.task.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    assert!(!local.gh.log.exists(), "Land here never calls gh");
    let tokens = github_token_at_start(&local.fixture.crew_log);
    assert!(!tokens.is_empty() && !tokens.contains(&Value::from("")));
    assert!(!ref_exists(&local.origin(), &local.branch()));
    local.stop().await;

    let remote = start().await;
    set_mode(&remote.fixture, FinishMode::Land).await;
    answer(&remote.fixture, &remote.card, "merge").await;
    remote.wait_done().await;
    assert_eq!(remote.gh.commands("merge"), 1);
    assert_eq!(github_token_at_start(&remote.fixture.crew_log), [""]);
    assert!(!github_token_at_start(&remote.fixture.assistant_log).contains(&Value::from("")));
    assert!(
        !events(&remote.fixture, remote.task.id)
            .iter()
            .any(|event| matches!(event.kind, TaskEventKind::LocalMerged { .. }))
    );
    remote.stop().await;
}

#[tokio::test]
async fn discard_cleans_this_computer_and_leaves_github_alone() {
    let started = start().await;
    let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);

    answer(&started.fixture, &started.card, "discard").await;
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 0);
    assert_eq!(started.gh.commands("close"), 0);
    assert_eq!(started.gh.state()["prs"][0]["state"], "OPEN");
    assert_eq!(
        git_output(
            &started.origin(),
            &["rev-parse", &started.branch_on_origin()]
        ),
        head
    );
    assert!(!ref_exists(&started.repo(), &started.branch()));
    assert!(ref_exists(&started.repo(), &kept_ref(started.task.id)));
    let receipt = note(&started.fixture, started.task.id, "Discarded").expect("receipt");
    assert!(
        receipt.body_html.contains("left on GitHub")
            && receipt.body_html.contains(PR_URL)
            && !receipt.body_html.contains("<a "),
        "{}",
        receipt.body_html
    );
    started.stop().await;
}

struct BrokenDiscard {
    started: Started,
    head: String,
    lock: PathBuf,
}

impl BrokenDiscard {
    async fn start(locked_ref: &str, uncommitted: Option<&str>) -> Self {
        let (fixture, gh) = pull_request_fixture(&json!([
            create_spawn_turn(),
            settle_turn(),
            immediate_turn(),
            settle_turn(),
            immediate_turn(),
            immediate_turn()
        ]))
        .await;
        let started = started(fixture, gh).await;
        let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
        if let Some(file) = uncommitted {
            std::fs::write(started.worktree().join(file), "draft\n").expect("uncommitted file");
        }
        let locked = match locked_ref {
            "refs/heads" => started.branch(),
            folder => format!("{folder}/{}", started.task.id),
        };
        let lock = started.repo().join(".git").join(format!("{locked}.lock"));
        std::fs::create_dir_all(lock.parent().expect("ref folder")).expect("ref folder");
        std::fs::write(&lock, "").expect("lock");
        answer(&started.fixture, &started.card, "discard").await;
        started
            .fixture
            .wait_for_assistant_log(|lines| {
                received_prompts(lines)
                    .iter()
                    .any(|prompt| prompt.contains("crewdeck could not finish it"))
            })
            .await;
        assert_eq!(
            task(&started.fixture, started.task.id).state,
            TaskState::Waiting
        );
        assert!(ref_exists(&started.repo(), &started.branch()));
        Self {
            started,
            head,
            lock,
        }
    }

    async fn settle_again(&self) -> Value {
        if self.lock.exists() {
            std::fs::remove_file(&self.lock).expect("remove lock");
        }
        self.started.fixture.post_user("settle it again").await;
        let lines = self
            .started
            .fixture
            .wait_for_assistant_log(|lines| settle_results(lines).len() == 2)
            .await;
        let gh = &self.started.gh;
        assert_eq!(gh.commands("create"), 1);
        assert_eq!(gh.commands("merge"), 0);
        assert_eq!(gh.state()["prs"][0]["state"], "OPEN");
        assert_eq!(
            git_output(
                &self.started.origin(),
                &["rev-parse", &self.started.branch_on_origin()]
            ),
            self.head
        );
        settle_results(&lines).remove(1)
    }

    async fn finish(&self) {
        let result = self.settle_again().await;
        let started = &self.started;
        assert_eq!(
            task(&started.fixture, started.task.id).state,
            TaskState::Done,
            "{result}"
        );
        assert!(!started.worktree().exists());
        assert!(!ref_exists(&started.repo(), &started.branch()));
        assert!(started.has_kept(&self.head));
        let kinds = events(&started.fixture, started.task.id);
        assert_eq!(
            kinds
                .iter()
                .filter(|event| matches!(event.kind, TaskEventKind::LocalDiscarded { .. }))
                .count(),
            1
        );
        assert!(!kinds.iter().any(|event| matches!(
            event.kind,
            TaskEventKind::LocalMergeRefused { .. } | TaskEventKind::ReviewRequested { .. }
        )));
        let receipt = note(&started.fixture, started.task.id, "Discarded").expect("receipt");
        assert!(receipt.body_html.contains(PR_URL), "{}", receipt.body_html);
    }
}

#[tokio::test]
async fn a_partially_cleaned_pull_request_discard_is_finished_by_the_next_settle() {
    let broken = BrokenDiscard::start("refs/heads", None).await;
    assert!(!broken.started.worktree().exists());
    broken.finish().await;
    broken.started.stop().await;
}

#[test]
fn a_failed_discard_is_finished_without_asking_for_a_commit() {
    run_with_three_quarters_of_the_stack(async {
        let broken = BrokenDiscard::start("refs/crewdeck/kept", Some("draft.txt")).await;
        assert!(broken.started.worktree().join("draft.txt").exists());
        broken
            .started
            .gh
            .set("fail", json!({"pr view": "GitHub is out of reach"}));
        broken.finish().await;
        let draft = format!("{}:draft.txt", kept_ref(broken.started.task.id));
        assert_eq!(
            git_output(&broken.started.repo(), &["show", &draft]),
            "draft"
        );
        broken.started.stop().await;
    });
}

#[tokio::test]
async fn a_failed_discard_is_finished_without_a_review() {
    let broken = BrokenDiscard::start("refs/crewdeck/kept", None).await;
    let fixture = &broken.started.fixture;
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    assert!(broken.started.worktree().exists());
    broken.finish().await;
    broken.started.stop().await;
}

#[test]
fn finishing_a_failed_discard_leaves_room_on_a_worker_thread_stack() {
    const WORKER_THREAD_STACK: usize = 2 * 1024 * 1024;

    std::thread::Builder::new()
        .stack_size(WORKER_THREAD_STACK / 4 * 3)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(async {
                    let broken = BrokenDiscard::start("refs/crewdeck/kept", None).await;
                    broken.finish().await;
                    broken.started.stop().await;
                });
        })
        .expect("thread")
        .join()
        .expect("the discard is finished");
}

#[tokio::test]
async fn a_recorded_discard_is_settled_by_the_next_settle() {
    let broken = BrokenDiscard::start("refs/heads", None).await;
    let started = &broken.started;
    std::fs::remove_file(&broken.lock).expect("remove lock");
    let report = Git::new(started.repo(), started.fixture.dir.path().join("worktrees"))
        .discard_task(started.task.id, &broken.head, DiscardUncommitted::Yes)
        .await
        .expect("discard");
    started
        .fixture
        .store
        .writer()
        .record_local_discarded(
            started.task.id,
            started.card.id,
            LocalMergeDetails {
                branch: Git::branch_name(started.task.id),
                base: "main".to_owned(),
                head: broken.head.clone(),
            },
            report.kept.reference,
            report.saved_head,
        )
        .await
        .expect("recorded discard");
    broken.finish().await;
    broken.started.stop().await;
}

#[tokio::test]
async fn a_failed_discard_of_a_moved_branch_shows_a_new_card_and_pushes_nothing() {
    let broken = BrokenDiscard::start("refs/crewdeck/kept", None).await;
    let newer = broken.started.commit("newer.txt");

    broken.settle_again().await;

    let card = broken.started.open_card();
    assert_ne!(card.id, broken.started.card.id);
    assert_eq!(option_ids(&card), ["check-again", "discard"]);
    assert!(card.body_html.contains(&newer), "{}", card.body_html);
    assert!(broken.started.worktree().join("newer.txt").exists());
    broken.started.stop().await;
}

#[tokio::test]
async fn a_failed_discard_of_a_pull_request_closed_meanwhile_offers_to_finish() {
    let broken = BrokenDiscard::start("refs/crewdeck/kept", None).await;
    let started = &broken.started;
    started.gh.set_pr("state", Value::from("CLOSED"));
    std::fs::remove_file(&broken.lock).expect("remove lock");

    started.fixture.post_user("settle it again").await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| settle_results(lines).len() == 2)
        .await;

    let result = settle_results(&lines).remove(1).to_string();
    assert!(result.contains("pullRequestEnded"), "{result}");
    assert_eq!(option_ids(&started.open_card()), ["check-again", "finish"]);
    assert!(started.worktree().exists());
    broken.started.stop().await;
}

#[tokio::test]
async fn a_refused_press_tells_the_user_and_the_assistant_and_keeps_the_task_open() {
    let started = start().await;
    started.gh.set_pr("isDraft", Value::from(true));

    answer(&started.fixture, &started.card, "merge").await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("crewdeck could not finish it"))
        })
        .await;

    let prompts = received_prompts(&lines);
    let prompt = prompts.last().expect("refusal prompt");
    assert!(prompt.contains("is a draft"), "{prompt}");
    assert!(prompt.contains("never rebase"), "{prompt}");
    assert_eq!(started.gh.commands("merge"), 0);
    assert_eq!(
        task(&started.fixture, started.task.id).state,
        TaskState::Waiting
    );
    let shown = note(&started.fixture, started.task.id, "Not merged").expect("note card");
    assert!(
        shown.body_html.contains("is a draft"),
        "{}",
        shown.body_html
    );
    let open = open_cards(&started.fixture, started.task.id);
    assert_eq!(open.len(), 1);
    assert_eq!(option_ids(&open[0]), ["check-again", "discard"]);
    started.stop().await;
}

#[tokio::test]
async fn an_unclear_merge_is_reported_with_the_address_and_not_sent_again() {
    let started = start().await;
    started.gh.set("mergeMode", Value::from("answerIsLost"));

    answer(&started.fixture, &started.card, "merge").await;
    wait_until(
        || note(&started.fixture, started.task.id, "Merge not confirmed").is_some(),
        "the unclear note",
    )
    .await;
    assert!(note(&started.fixture, started.task.id, "Not merged").is_none());

    let open = open_cards(&started.fixture, started.task.id);
    assert_eq!(option_ids(&open[0]), ["check-again", "discard"]);
    assert!(open[0].body_html.contains(PR_URL));
    answer(&started.fixture, &open[0], "check-again").await;
    wait_until(
        || {
            open_cards(&started.fixture, started.task.id)
                .first()
                .is_some_and(|card| card.id != open[0].id)
        },
        "a fresh card",
    )
    .await;
    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn a_merge_at_another_commit_is_never_noted_as_not_merged() {
    for (merged_before_the_press, views) in [(true, 1), (false, 2)] {
        let started = start().await;
        if merged_before_the_press {
            started.gh.set_pr("headRefOid", Value::from("e".repeat(40)));
            started.gh.set_pr("state", Value::from("MERGED"));
        } else {
            started
                .gh
                .set("mergeMode", Value::from("mergedElsewhereFirst"));
        }
        started.gh.set("viewsLeft", Value::from(views));

        answer(&started.fixture, &started.card, "merge").await;
        started
            .fixture
            .wait_for_assistant_log(|lines| {
                received_prompts(lines)
                    .iter()
                    .any(|prompt| prompt.contains("crewdeck could not finish it"))
            })
            .await;

        let shown = note(
            &started.fixture,
            started.task.id,
            "Merged at another commit",
        )
        .expect("note card");
        assert!(
            shown.body_html.contains("was merged on GitHub at commit"),
            "{}",
            shown.body_html
        );
        assert!(note(&started.fixture, started.task.id, "Not merged").is_none());
        assert_eq!(
            started.gh.commands("merge"),
            usize::from(!merged_before_the_press)
        );
        started.stop().await;
    }
}

#[tokio::test]
async fn a_pull_request_merged_on_github_finishes_the_task_by_itself() {
    let (mut fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    fixture.pull_request_poll = Duration::from_millis(100);
    let started = started(fixture, gh).await;

    started.gh.set_pr("state", Value::from("MERGED"));
    started.wait_done().await;

    assert_eq!(started.gh.commands("merge"), 0);
    assert!(note(&started.fixture, started.task.id, "Merged").is_some());
    assert!(open_cards(&started.fixture, started.task.id).is_empty());
    started.stop().await;
}

#[tokio::test]
async fn an_azure_devops_that_never_answers_does_not_hold_up_pull_requests() {
    let (mut fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let server = FakeTickets::start().await;
    fixture.keys = server.connect(&fixture.store).await;
    fixture.pull_request_poll = Duration::from_millis(100);
    let writer = fixture.store.writer();
    let place = TicketPlace {
        organization: server.organization.clone(),
        azure_project: PROJECT.to_owned(),
    };
    let settings = TicketSettings {
        project_id: fixture.project.id,
        organization: place.organization.clone(),
        azure_project: place.azure_project.clone(),
        send_comments: true,
    };
    let saved = writer.set_ticket_settings(settings).await;
    saved.expect("ticket settings");
    let started = started(fixture, gh).await;

    let writer = started.fixture.store.writer();
    let message = started.fixture.post_user("this is ticket 4312").await;
    let own = TaskTicket {
        place: place.clone(),
        ticket: 4312,
    };
    let linked = writer
        .link_ticket(started.task.id, Some(message.id), own, None)
        .await;
    linked.expect("link");
    server.board().hangs = true;
    let comment = NewTicketWrite {
        id: TicketWriteId::new(),
        task_id: started.task.id,
        place,
        kind: TicketWriteKind::Comment,
        ticket: Some(4312),
        content: "Fixed".to_owned(),
    };
    let id = comment.id;
    let saved = writer.save_own_ticket_comment(comment, None).await;
    saved.expect("save");
    let start = writer.start_ticket_write(id, None).await;
    assert!(matches!(start.expect("start"), TicketStart::Send(_)));
    wait_until(|| server.board().hanging > 0, "a look at the ticket").await;

    started.gh.set_pr("state", Value::from("MERGED"));
    started.wait_done().await;
    let open = started
        .fixture
        .read(|reader| reader.unsettled_ticket_writes());
    assert_eq!(open.len(), 1);
    started.stop().await;
}

#[tokio::test]
async fn a_project_without_a_github_origin_is_told_so_and_the_task_stays_open() {
    let crew_turns = json!([crew_commit_turn(), immediate_turn()]);
    let fixture = quick_fixture(
        &json!([create_spawn_turn(), settle_turn(), immediate_turn()]),
        &crew_turns,
    )
    .await;
    set_mode(&fixture, FinishMode::PullRequest).await;
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;

    let lines = fixture
        .wait_for_assistant_log(|lines| !settle_results(lines).is_empty())
        .await;

    let result = settle_results(&lines).remove(0).to_string();
    assert!(
        result.contains("not a repository on github.com"),
        "{result}"
    );
    let open = fixture.tasks().remove(0);
    assert_ne!(open.state, TaskState::Done);
    assert!(cards(&fixture, open.id).is_empty());
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn nothing_reaches_github_before_the_review_by_devin() {
    nothing_reaches_github_before_the_review(AgentKind::Devin).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_reaches_github_before_the_review_by_claude() {
    nothing_reaches_github_before_the_review(AgentKind::Claude).await;
}

async fn nothing_reaches_github_before_the_review(reviewer: AgentKind) {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let builder_turns = json!([crew_commit_turn(), immediate_turn()]);
    let review = json!([reviewer_turn("looksGood", "no problems", &json!([]))]);
    if reviewer == AgentKind::Claude {
        fixture.replace_crew_script(&claude_review_script(&builder_turns, &review));
    } else {
        install_crew_script(
            &fixture,
            &builder_turns,
            "opus",
            &review,
            &["swe-2-1-medium", "opus"],
        );
    }
    fixture
        .store
        .writer()
        .set_project_crew_agent(fixture.project.id, reviewer)
        .await
        .expect("crew agent");
    fixture
        .store
        .writer()
        .set_project_care(fixture.project.id, CareLevel::Default)
        .await
        .expect("default care");
    fixture
        .store
        .writer()
        .set_reviewer_agent(Some(reviewer))
        .await
        .expect("reviewer agent");
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    wait_until(|| !fixture.tasks().is_empty(), "the task").await;
    let task_id = fixture.tasks()[0].id;

    wait_for_review_request(&fixture, task_id).await;

    assert!(!gh.log.exists(), "gh was called before the review");
    let origin = fixture.dir.path().join("origin.git");
    let branches = git_output(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(branches, "refs/heads/main");

    let (_, card) = wait_for_merge_card(&fixture).await;
    let reviewers = fixture
        .sessions(task_id)
        .into_iter()
        .filter(|session| session.role == SessionRole::Reviewer)
        .map(|session| session.agent)
        .collect::<Vec<_>>();
    assert_eq!(reviewers, [reviewer]);
    assert!(
        card.body_html.starts_with("<p>Review: looks good"),
        "{}",
        card.body_html
    );
    let tokens = github_token_at_start(&fixture.crew_log);
    let withheld = tokens.iter().filter(|token| *token == "").count();
    assert!(withheld >= 2, "builder and reviewer: {tokens:?}");
    answer(&fixture, &card, "merge").await;
    wait_until(
        || task(&fixture, task_id).state == TaskState::Done,
        "the reviewed task to finish",
    )
    .await;
    assert_eq!(gh.commands("merge"), 1);
    fixture.stop(assistant, crew).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_review_answered_by_the_builder_model_opens_no_pull_request() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let mut script = claude_review_script(
        &json!([crew_commit_turn(), immediate_turn()]),
        &json!([reviewer_turn("looksGood", "no problems", &json!([]))]),
    );
    script["answeredBy"] = json!({"claude-opus-5-6":"claude-opus-5-5"});
    fixture.replace_crew_script(&script);
    let writer = fixture.store.writer();
    let project = fixture.project.id;
    writer
        .set_project_crew_agent(project, AgentKind::Claude)
        .await
        .expect("crew agent");
    writer
        .set_project_care(project, CareLevel::Default)
        .await
        .expect("default care");
    writer
        .set_reviewer_agent(Some(AgentKind::Claude))
        .await
        .expect("reviewer agent");
    writer
        .set_project_reviewer_model(project, Some("claude-opus-5-6".to_owned()))
        .await
        .expect("reviewer model");
    let (assistant, crew) = fixture.start().await;
    fixture.post_user("add hello.txt").await;
    let reviewers = || {
        fixture
            .tasks()
            .first()
            .map(|task| fixture.sessions(task.id))
            .unwrap_or_default()
            .into_iter()
            .filter(|session| session.role == SessionRole::Reviewer)
            .map(|session| session.model)
            .collect::<Vec<_>>()
    };

    wait_until(|| reviewers().len() == 2, "the second review").await;

    assert!(!gh.log.exists(), "gh was called before a counted review");
    let origin = fixture.dir.path().join("origin.git");
    let branches = git_output(&origin, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(branches, "refs/heads/main");

    let (_, card) = wait_for_merge_card(&fixture).await;
    assert_eq!(reviewers(), ["claude-opus-5-6", "claude-sonnet-5-5"]);
    assert!(
        card.body_html
            .starts_with("<p>Review: looks good · claude-sonnet-5-5 on Claude"),
        "{}",
        card.body_html
    );
    assert_eq!(gh.commands("create"), 1);
    fixture.stop(assistant, crew).await;
}

#[tokio::test]
async fn a_branch_a_cloud_worker_already_pushed_becomes_the_pull_request() {
    let started = start_in_cloud(Duration::from_secs(60)).await;

    assert_eq!(started.gh.commands("create"), 1);
    answer(&started.fixture, &started.card, "merge").await;
    started.wait_done().await;
    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn a_note_on_the_press_reaches_the_assistant_with_the_outcome() {
    let started = start().await;

    answer_with_note(&started.fixture, &started.card, "merge", Some("ship it")).await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| {
            received_prompts(lines)
                .iter()
                .any(|prompt| prompt.contains("ship it"))
        })
        .await;

    let prompts = received_prompts(&lines);
    let prompt = prompts.last().expect("outcome prompt");
    assert!(prompt.contains("is merged on GitHub"), "{prompt}");
    assert!(prompt.contains("they need to pull"), "{prompt}");
    started.stop().await;
}

async fn start_polling() -> Started {
    let (mut fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    fixture.pull_request_poll = Duration::from_millis(100);
    started(fixture, gh).await
}

#[tokio::test]
async fn newer_commits_after_an_outside_merge_wait_for_the_user_across_a_restart() {
    let mut started = start_polling().await;
    let merged = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    let newer = started.commit("newer.txt");
    started.gh.set_pr("state", Value::from("MERGED"));

    let card = started.wait_for_card_showing(&newer).await;
    let branch = Git::branch_name(started.task.id);
    for shown in [merged.as_str(), branch.as_str(), PR_URL, "not merged"] {
        assert!(
            card.body_html.contains(shown),
            "{shown}: {}",
            card.body_html
        );
    }
    assert_eq!(option_ids(&card), ["finish"]);
    assert_ne!(card.id, started.card.id);

    started.assistant.shutdown().await.expect("assistant stop");
    started.crew.shutdown().await;
    let views = started.gh.commands("view");
    let (assistant, crew) = started.fixture.start().await;
    started.assistant = assistant;
    started.crew = crew;
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(
        started.gh.commands("view"),
        views,
        "a recorded merge is not read again"
    );
    assert_eq!(started.open_card().id, card.id);
    assert!(started.worktree().exists());
    assert_ne!(
        task(&started.fixture, started.task.id).state,
        TaskState::Done
    );

    answer(&started.fixture, &card, "finish").await;
    started.wait_done().await;

    assert!(started.has_kept(&newer) && started.has_kept(&merged));
    assert!(!started.worktree().exists());
    assert!(!ref_exists(&started.repo(), &started.branch()));
    let receipt = note(&started.fixture, started.task.id, "Merged").expect("receipt");
    assert!(receipt.body_html.contains(&newer), "{}", receipt.body_html);
    assert_eq!(started.gh.commands("create"), 1);
    assert_eq!(started.gh.commands("merge"), 0);
    started.stop().await;
}

#[tokio::test]
async fn settling_newer_commits_after_an_outside_merge_offers_only_to_finish() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let started = started(fixture, gh).await;
    let newer = started.commit("newer.txt");
    started.gh.set_pr("state", Value::from("MERGED"));

    started.fixture.post_user("finish it").await;
    let card = started.wait_for_card_showing(&newer).await;
    started.fixture.post_user("finish it").await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| settle_results(lines).len() == 3)
        .await;

    for result in &settle_results(&lines)[1..] {
        let result = result.to_string();
        assert!(result.contains("pullRequestEnded"), "{result}");
        assert!(result.contains(&newer), "{result}");
    }
    assert_eq!(started.open_card().id, card.id);

    let newest = started.commit("newest.txt");
    answer(&started.fixture, &card, "finish").await;
    let card = started.wait_for_card_showing(&newest).await;
    assert!(
        started.worktree().exists(),
        "an unseen commit needs a new yes"
    );
    answer(&started.fixture, &card, "finish").await;
    started.wait_done().await;

    assert!(started.has_kept(&newest));
    assert_eq!(started.gh.commands("create"), 1);
    assert_eq!(started.gh.commands("merge"), 0);
    started.stop().await;
}

#[tokio::test]
async fn pressing_merge_after_an_outside_merge_keeps_the_newer_commits_until_told() {
    for press in ["merge", "discard"] {
        let started = start().await;
        let newer = started.commit("newer.txt");
        started.gh.set_pr("state", Value::from("MERGED"));

        answer(&started.fixture, &started.card, press).await;
        let card = started.wait_for_card_showing(&newer).await;
        let lines = started
            .fixture
            .wait_for_assistant_log(|lines| {
                received_prompts(lines)
                    .iter()
                    .any(|prompt| prompt.contains("does not open a second pull request"))
            })
            .await;

        assert!(!lines.is_empty());
        assert_eq!(option_ids(&card), ["finish"], "{press}");
        assert!(started.worktree().exists(), "{press}");
        assert_eq!(started.gh.commands("merge"), 0, "{press}");
        started.stop().await;
    }
}

#[tokio::test]
async fn uncommitted_changes_after_an_outside_merge_are_named_and_never_removed() {
    let started = start_polling().await;
    let draft = started.worktree().join("draft.txt");
    std::fs::write(&draft, "draft\n").expect("draft");
    started.gh.set_pr("state", Value::from("MERGED"));

    let card = started.wait_for_card_showing("uncommitted changes").await;
    answer(&started.fixture, &card, "finish").await;
    wait_until(
        || {
            open_cards(&started.fixture, started.task.id)
                .iter()
                .any(|open| open.id != card.id)
        },
        "the card to come back",
    )
    .await;
    assert!(draft.exists());

    std::fs::remove_file(&draft).expect("remove draft");
    started.wait_done().await;
    assert!(!started.worktree().exists());
    started.stop().await;
}

#[tokio::test]
async fn a_pull_request_task_history_never_names_a_local_merge() {
    let mut started = start().await;
    started.commit("newer.txt");
    started.assistant.shutdown().await.expect("assistant stop");
    started.crew.shutdown().await;
    answer(&started.fixture, &started.card, "discard").await;
    started
        .fixture
        .store
        .writer()
        .transition_task(started.task.id, TaskState::Running, None)
        .await
        .expect("running again");

    let (assistant, crew) = started.fixture.start().await;
    started.assistant = assistant;
    started.crew = crew;
    wait_until(
        || !open_cards(&started.fixture, started.task.id).is_empty(),
        "a new card after the refused discard",
    )
    .await;

    let reasons = events(&started.fixture, started.task.id)
        .into_iter()
        .filter_map(|event| match event.kind {
            TaskEventKind::StateChanged { reason, .. } => reason,
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        reasons
            .iter()
            .any(|reason| reason == "the work is ready for a merge decision"),
        "{reasons:?}"
    );
    assert!(
        !reasons.iter().any(|reason| reason.contains("local merge")),
        "{reasons:?}"
    );
    started.stop().await;
}

#[derive(Clone, Copy, PartialEq)]
enum TaskSide {
    Same,
    Newer,
    DifferentOnGitHub,
    Dirty,
}

#[derive(Clone, Copy)]
struct Cell<'a> {
    title: &'a str,
    options: &'a [&'a str],
    receipt: &'a str,
}

const ELSEWHERE: &str = "dddddddddddddddddddddddddddddddddddddddd";

async fn check_cell(github: &str, side: TaskSide, cell: Cell<'_>) {
    let pressed = !cell.options.is_empty();
    tokio::join!(check_cell_with(github, side, cell, false), async {
        if pressed {
            check_cell_with(github, side, cell, true).await;
        }
    });
}

async fn check_cell_with(github: &str, side: TaskSide, cell: Cell<'_>, ignored_file: bool) {
    let started = start_polling().await;
    let mut commit = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    let draft = started.worktree().join("draft.txt");
    match side {
        TaskSide::Same => {}
        TaskSide::Newer => commit = started.commit("newer.txt"),
        TaskSide::DifferentOnGitHub => {
            started.gh.set_pr("pinnedHead", Value::from(true));
            started.gh.set_pr("headRefOid", Value::from(ELSEWHERE));
        }
        TaskSide::Dirty => std::fs::write(&draft, "draft\n").expect("draft"),
    }
    if ignored_file {
        started.add_ignored_file();
    }
    started.gh.set_pr("state", Value::from(github));

    if !cell.options.is_empty() {
        let shown = || {
            open_cards(&started.fixture, started.task.id)
                .into_iter()
                .find(|card| card.title.starts_with(cell.title))
        };
        wait_until(|| shown().is_some(), cell.title).await;
        let mut card = shown().expect("card");
        assert_eq!(option_ids(&card), cell.options, "{}", card.body_html);
        assert!(card.body_html.contains(&commit), "{}", card.body_html);
        assert!(
            card.body_html.contains("Ignored files"),
            "{}",
            card.body_html
        );
        let choice = cell.options[cell.options.len() - 1];
        if side == TaskSide::Dirty {
            assert!(
                card.body_html.contains("uncommitted changes"),
                "{}",
                card.body_html
            );
            if choice == "finish" {
                answer(&started.fixture, &card, choice).await;
                wait_until(
                    || shown().is_some_and(|next| next.id != card.id),
                    "the card to come back",
                )
                .await;
                assert!(draft.exists());
                commit = started.commit("draft.txt");
                card = started.wait_for_card_showing(&commit).await;
            }
        }
        answer(&started.fixture, &card, choice).await;
    }
    started.wait_done().await;

    let receipt = note(&started.fixture, started.task.id, cell.receipt).expect("receipt");
    let kept = kept_ref(started.task.id);
    assert!(receipt.body_html.contains(&kept), "{}", receipt.body_html);
    if !cell.options.is_empty() {
        assert!(
            receipt.body_html.contains("were removed with it")
                || receipt.body_html.contains("were removed with the worktree"),
            "{}",
            receipt.body_html
        );
    }
    if github != "OPEN" {
        for wrong in ["without merging them", "close it", "Close the pull request"] {
            assert!(!receipt.body_html.contains(wrong), "{}", receipt.body_html);
        }
    }
    assert!(started.has_kept(&commit));
    if side == TaskSide::Dirty {
        let file = format!("{kept}:draft.txt");
        assert_eq!(git_output(&started.repo(), &["show", &file]), "draft");
    }
    assert!(!started.worktree().exists());
    assert!(!ref_exists(&started.repo(), &started.branch()));
    assert_eq!(started.gh.commands("create"), 1);
    assert_eq!(started.gh.commands("merge"), 0);
    assert_eq!(started.gh.commands("close"), 0);
    started.stop().await;
}

const NOT_READY: Cell<'_> = Cell {
    title: "Not ready to merge",
    options: &["check-again", "discard"],
    receipt: "Discarded",
};

const CLOSED: Cell<'_> = Cell {
    title: "Closed without merging",
    options: &["check-again", "finish"],
    receipt: "Closed without merging",
};

#[tokio::test]
async fn open_at_the_tasks_commit_offers_merge_or_discard() {
    let cell = Cell {
        title: "Merge ",
        options: &["merge", "discard"],
        receipt: "Discarded",
    };
    check_cell("OPEN", TaskSide::Same, cell).await;
}

#[tokio::test]
async fn open_with_newer_local_commits_discards_and_keeps_the_newest() {
    check_cell("OPEN", TaskSide::Newer, NOT_READY).await;
}

#[tokio::test]
async fn open_at_a_different_commit_on_github_can_be_discarded() {
    check_cell("OPEN", TaskSide::DifferentOnGitHub, NOT_READY).await;
}

#[tokio::test]
async fn open_with_uncommitted_changes_is_not_ready_and_discard_keeps_them() {
    check_cell("OPEN", TaskSide::Dirty, NOT_READY).await;
}

#[tokio::test]
async fn closed_at_the_tasks_commit_offers_to_finish() {
    check_cell("CLOSED", TaskSide::Same, CLOSED).await;
}

#[tokio::test]
async fn closed_with_newer_local_commits_finishes_and_keeps_them() {
    check_cell("CLOSED", TaskSide::Newer, CLOSED).await;
}

#[tokio::test]
async fn closed_at_a_different_commit_on_github_finishes_at_the_local_commit() {
    check_cell("CLOSED", TaskSide::DifferentOnGitHub, CLOSED).await;
}

#[tokio::test]
async fn closed_with_uncommitted_changes_waits_until_they_are_committed() {
    check_cell("CLOSED", TaskSide::Dirty, CLOSED).await;
}

#[tokio::test]
async fn merged_at_the_tasks_commit_finishes_without_a_press() {
    let cell = Cell {
        title: "",
        options: &[],
        receipt: "Merged:",
    };
    check_cell("MERGED", TaskSide::Same, cell).await;
}

#[tokio::test]
async fn merged_with_newer_local_commits_finishes_and_keeps_them() {
    let cell = Cell {
        title: "Merged without the newer commits",
        options: &["finish"],
        receipt: "Merged without the newer commits",
    };
    check_cell("MERGED", TaskSide::Newer, cell).await;
}

#[tokio::test]
async fn merged_at_a_different_commit_says_so_and_keeps_the_local_commit() {
    let cell = Cell {
        title: "Merged at another commit",
        options: &["finish"],
        receipt: "Merged at another commit",
    };
    check_cell("MERGED", TaskSide::DifferentOnGitHub, cell).await;
}

#[tokio::test]
async fn merged_with_uncommitted_changes_waits_until_they_are_committed() {
    let cell = Cell {
        title: "Merged, but not cleaned up",
        options: &["finish"],
        receipt: "Merged without the newer commits",
    };
    check_cell("MERGED", TaskSide::Dirty, cell).await;
}

#[tokio::test]
async fn a_merge_at_a_commit_the_worker_pushed_itself_finishes_as_this_tasks_merge() {
    let started = start_polling().await;
    let pushed = started.commit("pushed.txt");
    started.gh.set_pr("pinnedHead", Value::from(true));
    started.gh.set_pr("headRefOid", Value::from(pushed.clone()));
    started.gh.set_pr("state", Value::from("MERGED"));

    started.wait_done().await;

    let receipt = note(&started.fixture, started.task.id, "Merged:").expect("receipt");
    assert!(receipt.body_html.contains(&pushed), "{}", receipt.body_html);
    assert!(started.has_kept(&pushed));
    started.stop().await;
}

#[tokio::test]
async fn a_reopened_pull_request_is_not_finished_as_closed() {
    let started = start().await;
    started.gh.set_pr("state", Value::from("CLOSED"));
    answer(&started.fixture, &started.card, "discard").await;
    let closed = started.wait_for_card_showing("was closed on GitHub").await;
    assert!(started.worktree().exists());

    started.gh.set_pr("state", Value::from("OPEN"));
    answer(&started.fixture, &closed, "finish").await;
    let open = started.wait_for_card_showing("Merge squashes").await;

    assert_eq!(option_ids(&open), ["merge", "discard"]);
    assert!(started.worktree().exists());
    started.stop().await;
}

#[tokio::test]
async fn settling_new_work_after_the_pull_request_was_closed_keeps_one_card() {
    let (fixture, gh) = pull_request_fixture(&json!([
        create_spawn_turn(),
        settle_turn(),
        settle_turn(),
        settle_turn(),
        immediate_turn(),
        immediate_turn()
    ]))
    .await;
    let started = started(fixture, gh).await;
    let newer = started.commit("newer.txt");
    started.gh.set_pr("state", Value::from("CLOSED"));

    started.fixture.post_user("finish it").await;
    let card = started.wait_for_card_showing(&newer).await;
    started.fixture.post_user("finish it").await;
    let lines = started
        .fixture
        .wait_for_assistant_log(|lines| settle_results(lines).len() == 3)
        .await;

    for result in &settle_results(&lines)[1..] {
        let result = result.to_string();
        assert!(result.contains("pullRequestEnded"), "{result}");
        assert!(!result.contains("settle_task with outcome done again"));
    }
    assert_eq!(started.open_card().id, card.id);
    assert_eq!(started.gh.commands("create"), 1);
    started.stop().await;
}

#[tokio::test]
async fn an_outside_merge_seen_without_a_press_keeps_a_worktree_with_ignored_files() {
    let started = start_polling().await;
    let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    let ignored = started.add_ignored_file();

    started.gh.set_pr("state", Value::from("MERGED"));

    started.check_kept_for(&ignored, &head).await;
    started.stop().await;
}

#[tokio::test]
async fn a_press_that_did_not_cause_the_merge_keeps_a_worktree_with_ignored_files() {
    for press in ["merge", "discard"] {
        let started = start().await;
        let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
        let ignored = started.add_ignored_file();
        started.gh.set_pr("state", Value::from("MERGED"));

        answer(&started.fixture, &started.card, press).await;

        started.check_kept_for(&ignored, &head).await;
        assert_eq!(started.gh.commands("merge"), 0, "{press}");
        started.stop().await;
    }
}

#[tokio::test]
async fn an_unclear_merge_seen_later_without_a_press_keeps_a_worktree_with_ignored_files() {
    let started = start_polling().await;
    let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    let ignored = started.add_ignored_file();
    started.gh.set("mergeMode", Value::from("answerIsLost"));
    answer(&started.fixture, &started.card, "merge").await;
    started
        .wait_for_card_showing("will not send the merge again")
        .await;

    started.gh.set_pr("state", Value::from("MERGED"));

    started.check_kept_for(&ignored, &head).await;
    assert_eq!(started.gh.commands("merge"), 1);
    started.stop().await;
}

#[tokio::test]
async fn merge_on_the_card_removes_ignored_files_and_says_so_before_and_after() {
    let started = start().await;
    let ignored = started.add_ignored_file();
    assert!(
        started.card.body_html.contains("Ignored files"),
        "{}",
        started.card.body_html
    );

    answer(&started.fixture, &started.card, "merge").await;
    started.wait_done().await;

    assert!(!ignored.exists() && !started.worktree().exists());
    let receipt = note(&started.fixture, started.task.id, "Merged:").expect("receipt");
    assert!(
        receipt.body_html.contains("were removed with it"),
        "{}",
        receipt.body_html
    );
    started.stop().await;
}

#[tokio::test]
async fn cloud_work_pushed_after_the_merged_commit_is_fetched_before_any_cleanup() {
    let started = start_in_cloud(Duration::from_millis(100)).await;
    let merged = git_output(&started.repo(), &["rev-parse", &started.branch()]);
    let vm = started.fixture.dir.path().join("vm");
    run_git(&vm, &["commit", "--allow-empty", "-m", "late cloud work"]);
    let late = git_output(&vm, &["rev-parse", "HEAD"]);
    started.gh.set_pr("pinnedHead", Value::from(true));
    started.gh.set_pr("headRefOid", Value::from(merged));
    run_git(&vm, &["push", "-q", "origin", "HEAD"]);
    started.gh.set_pr("state", Value::from("MERGED"));

    let card = started.wait_for_card_showing(&late).await;

    assert_eq!(option_ids(&card), ["finish"]);
    assert!(started.worktree().exists());
    answer(&started.fixture, &card, "finish").await;
    started.wait_done().await;
    assert!(started.has_kept(&late));
    started.stop().await;
}

fn put_programs_in_the_task_folder(started: &Started) -> PathBuf {
    let marker = started.fixture.dir.path().join("ran");
    let shown = marker.to_string_lossy().replace('\\', "/");
    let exclude = started.repo().join(".git/info/exclude");
    std::fs::write(exclude, ".env\nown/\n").expect("exclude");
    let own = started.worktree().join("own");
    std::fs::create_dir_all(own.join("hooks")).expect("programs");
    for program in [
        "monitor",
        "hooks/post-checkout",
        "hooks/post-index-change",
        "hooks/reference-transaction",
    ] {
        let file = own.join(program);
        std::fs::write(&file, format!("#!/bin/sh\necho {program} >> '{shown}'\n"))
            .expect("program");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("mode");
        }
    }
    for (key, value) in [
        ("core.hooksPath", "own/hooks"),
        ("core.fsmonitor", "own/monitor"),
    ] {
        run_git(&started.repo(), &["config", key, value]);
    }
    marker
}

#[tokio::test]
async fn programs_in_a_task_folder_never_run_while_its_pull_request_is_read_or_finished() {
    for step in ["refresh", "merge", "discard", "merged elsewhere"] {
        let started = start_polling().await;
        let head = git_output(&started.repo(), &["rev-parse", &started.branch()]);
        let marker = put_programs_in_the_task_folder(&started);
        match step {
            "refresh" => {
                let file = started.worktree().join("later.txt");
                std::fs::write(file, "later\n").expect("edit");
                started.wait_for_card_showing("uncommitted changes").await;
            }
            "merged elsewhere" => {
                started.gh.set_pr("state", Value::from("MERGED"));
                started.wait_done().await;
                assert!(started.worktree().exists(), "ignored files keep the folder");
            }
            press => {
                answer(&started.fixture, &started.card, press).await;
                started.wait_done().await;
                assert!(!started.worktree().exists(), "{press}");
            }
        }

        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert_eq!(ran, "", "{step}");
        assert!(step == "refresh" || started.has_kept(&head), "{step}");
        started.stop().await;
    }
}

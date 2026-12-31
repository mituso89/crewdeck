#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crewdeck_git::{Git, SecondTarget, SecondWork};
use crewdeck_store::{
    BatchTask, LocalMergeCardDetails, NewAgentSession, NewMergeBatch, OpenedPullRequest,
    PullRequestCardDetails, Store, Writer,
};
use crewdeck_types::{
    AgentKind, AgentSessionId, Card, CardId, CardShape, CommitIntoTarget, DecisionOption,
    DiffLineKind, FileChange, MergeFileRequest, MergeFiles, PullRequestEnd, ReviewFinding,
    ReviewRequest, ReviewVerdict, SessionRole, SessionState, TaskId, TaskState, WorkerLocation,
};

struct Fixture {
    _dir: tempfile::TempDir,
    store: Arc<Store>,
    task: TaskId,
}

fn session(task_id: TaskId, role: SessionRole) -> NewAgentSession {
    let id = AgentSessionId::new();
    NewAgentSession {
        id,
        task_id,
        agent: AgentKind::Devin,
        model: Some(match role {
            SessionRole::Builder => "swe-2".to_owned(),
            SessionRole::Reviewer => "opus".to_owned(),
        }),
        mode: None,
        acp_session_id: id.to_string(),
        worktree_path: None,
        role,
        worker_location: WorkerLocation::Local,
    }
}

fn finding(line: Option<u32>, note: &str) -> ReviewFinding {
    ReviewFinding {
        file: "src/lib.rs".to_owned(),
        line,
        note: note.to_owned(),
    }
}

impl Fixture {
    async fn new() -> Self {
        Self::at(Path::new("/repo")).await
    }

    async fn at(repo: &Path) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let project = writer
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        let task = writer
            .create_task(project.id, "Fix it", "brief")
            .await
            .unwrap();
        writer
            .transition_task(task.id, TaskState::Running, None)
            .await
            .unwrap();
        writer
            .record_session(session(task.id, SessionRole::Builder), "prompt".to_owned())
            .await
            .unwrap();
        Self {
            _dir: dir,
            store,
            task: task.id,
        }
    }

    async fn review(&self, head: &str, verdict: ReviewVerdict, findings: Vec<ReviewFinding>) {
        let writer = self.store.writer();
        let reviewer = writer
            .record_review_session(
                session(self.task, SessionRole::Reviewer),
                ReviewRequest {
                    head: head.to_owned(),
                    base: "base".to_owned(),
                    builder_model: Some("swe-2".to_owned()),
                    reviewer_model: "opus".to_owned(),
                    asked_model: None,
                },
            )
            .await
            .unwrap();
        writer
            .record_review(reviewer.id, verdict, "summary".to_owned(), findings)
            .await
            .unwrap();
        writer
            .set_session_state(reviewer.id, SessionState::Closed, None)
            .await
            .unwrap();
    }

    async fn merge_card(&self, base_head: &str, head: &str) -> Card {
        self.store
            .writer()
            .emit_local_merge_card(
                self.task,
                "Merge it?",
                "body",
                CardShape::Decision {
                    options: ["land", "discard"]
                        .map(|id| DecisionOption {
                            id: id.to_owned(),
                            label: id.to_owned(),
                            recommended: false,
                        })
                        .to_vec(),
                    answer: None,
                    expired_at_ms: None,
                },
                LocalMergeCardDetails {
                    branch: "task".to_owned(),
                    base: "main".to_owned(),
                    base_head: base_head.to_owned(),
                    head: head.to_owned(),
                },
            )
            .await
            .unwrap()
    }

    async fn pull_request_card(
        &self,
        base_head: Option<&str>,
        head: &str,
        ended: Option<PullRequestEnd>,
    ) -> CardId {
        self.pull_request_card_by(&self.store.writer(), base_head, head, ended)
            .await
    }

    async fn pull_request_card_by(
        &self,
        writer: &Writer,
        base_head: Option<&str>,
        head: &str,
        ended: Option<PullRequestEnd>,
    ) -> CardId {
        writer
            .emit_pull_request_merge_card(
                self.task,
                "Merge pull request 1?",
                "body",
                CardShape::Decision {
                    options: vec![DecisionOption {
                        id: "merge".to_owned(),
                        label: "Merge".to_owned(),
                        recommended: false,
                    }],
                    answer: None,
                    expired_at_ms: None,
                },
                PullRequestCardDetails {
                    url: "https://github.com/acme/demo/pull/1".to_owned(),
                    head: head.to_owned(),
                    base: "main".to_owned(),
                    base_head: base_head.map(str::to_owned),
                    checks: Vec::new(),
                    task_head: "newer local work".to_owned(),
                    ended,
                    need: None,
                },
                None,
            )
            .await
            .unwrap()
            .id
    }
}

#[tokio::test]
async fn a_merge_card_gives_every_finding_of_its_own_commit() {
    let fixture = Fixture::new().await;
    let stale = finding(Some(1), "fixed since");
    let current = vec![
        finding(Some(7), "a <b>name</b> to improve"),
        finding(None, "no line known"),
    ];
    fixture
        .review("old", ReviewVerdict::NeedsChanges, vec![stale])
        .await;
    fixture
        .review("new", ReviewVerdict::LooksGood, current.clone())
        .await;
    let card = fixture.merge_card("base", "new").await;

    let review = crewdeck_core::merge_review(&fixture.store, card.id)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(review.head, "new");
    assert!(review.reviewed);
    assert_eq!(review.findings, current);
}

#[tokio::test]
async fn findings_of_an_older_commit_are_never_given_as_current() {
    let fixture = Fixture::new().await;
    fixture
        .review(
            "old",
            ReviewVerdict::NeedsChanges,
            vec![finding(Some(1), "about the old commit")],
        )
        .await;
    let card = fixture.merge_card("base", "new").await;

    let review = crewdeck_core::merge_review(&fixture.store, card.id)
        .await
        .unwrap()
        .unwrap();

    assert!(!review.reviewed);
    assert!(review.findings.is_empty());
}

#[tokio::test]
async fn cards_without_a_local_merge_have_no_review() {
    let fixture = Fixture::new().await;
    let note = fixture
        .store
        .writer()
        .emit_card(fixture.task, "Note", "body", CardShape::Note)
        .await
        .unwrap();
    for card in [note.id, CardId::new()] {
        let review = crewdeck_core::merge_review(&fixture.store, card)
            .await
            .unwrap();
        assert_eq!(review, None);
    }
}

struct RepoFixture {
    fixture: Fixture,
    repo: tempfile::TempDir,
}

impl RepoFixture {
    async fn new() -> Self {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("kept.txt"), "one\ntwo\n").unwrap();
        commit(repo.path());
        Self {
            fixture: Fixture::at(repo.path()).await,
            repo,
        }
    }

    fn head(&self) -> String {
        git(self.repo.path(), &["rev-parse", "HEAD"])
    }

    async fn card_for(&self, write: impl FnOnce(&Path)) -> CardId {
        let base = self.head();
        write(self.repo.path());
        commit(self.repo.path());
        self.fixture.merge_card(&base, &self.head()).await.id
    }

    async fn files(&self, card: CardId) -> MergeFiles {
        crewdeck_core::merge_files(&self.fixture.store, card)
            .await
            .unwrap()
            .unwrap()
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn commit(repo: &Path) {
    git(repo, &["add", "-A", "-f"]);
    git(repo, &["commit", "-q", "-m", "change"]);
}

#[tokio::test]
async fn a_merge_card_lists_the_files_between_its_base_and_head() {
    let fixture = RepoFixture::new().await;
    let card = fixture
        .card_for(|repo| {
            std::fs::write(repo.join("kept.txt"), "one\n2\nthree\n").unwrap();
            std::fs::write(repo.join("picture.bin"), "a\0b").unwrap();
        })
        .await;
    std::fs::write(fixture.repo.path().join("later.txt"), "later\n").unwrap();
    commit(fixture.repo.path());

    let files = fixture.files(card).await;

    assert_eq!((files.total, files.added, files.removed), (2, 2, 1));
    let kept = &files.files[0];
    assert_eq!(
        (kept.path.as_str(), kept.change),
        ("kept.txt", FileChange::Modified)
    );
    assert_eq!((kept.added, kept.removed, kept.binary), (2, 1, false));
    let picture = &files.files[1];
    assert_eq!((picture.change, picture.binary), (FileChange::Added, true));
}

#[tokio::test]
async fn a_long_list_is_cut_but_always_keeps_files_that_may_hold_secrets() {
    let fixture = RepoFixture::new().await;
    let card = fixture
        .card_for(|repo| {
            for index in 0..310 {
                std::fs::write(repo.join(format!("a{index:03}.txt")), "x\n").unwrap();
            }
            std::fs::create_dir(repo.join("z")).unwrap();
            std::fs::write(repo.join("z/.env"), "KEY=1\n").unwrap();
        })
        .await;

    let files = fixture.files(card).await;

    assert_eq!((files.total, files.added, files.secrets), (311, 311, 1));
    assert_eq!(files.files.len(), 300);
    assert_eq!(files.files[0].path, "z/.env");
    assert_eq!(files.files[0].index, 310);
    assert!(files.files[0].secret);
    assert!(!files.files[1].secret);
}

#[tokio::test]
async fn a_change_that_cannot_be_read_says_why() {
    let fixture = RepoFixture::new().await;
    let missing = "0123456789abcdef0123456789abcdef01234567";
    let card = fixture.fixture.merge_card(missing, &fixture.head()).await;
    let error = crewdeck_core::merge_files(&fixture.fixture.store, card.id)
        .await
        .unwrap_err();
    assert!(error.message.contains("git"), "{}", error.message);
}

#[tokio::test]
async fn the_diff_of_a_listed_file_comes_from_the_commits_on_the_card() {
    let fixture = RepoFixture::new().await;
    let card = fixture
        .card_for(|repo| {
            std::fs::write(repo.join("kept.txt"), "one\n2\n").unwrap();
            std::fs::write(repo.join(".env"), "KEY=1\n").unwrap();
        })
        .await;
    std::fs::write(fixture.repo.path().join("kept.txt"), "later\n").unwrap();
    let files = fixture.files(card).await;
    let mut shown = Vec::new();
    for file in &files.files {
        let input = MergeFileRequest {
            card_id: card,
            index: file.index,
        };
        let diff = crewdeck_core::merge_file_diff(&fixture.fixture.store, input)
            .await
            .unwrap();
        let lines = diff
            .lines
            .into_iter()
            .filter(|line| line.kind != DiffLineKind::Hunk)
            .map(|line| (line.kind, line.text))
            .collect::<Vec<_>>();
        shown.push((file.path.as_str(), lines));
    }
    let line = |kind, text: &str| (kind, text.to_owned());
    assert_eq!(
        shown,
        [
            (".env", vec![line(DiffLineKind::Added, "KEY=1")]),
            (
                "kept.txt",
                vec![
                    line(DiffLineKind::Context, "one"),
                    line(DiffLineKind::Removed, "two"),
                    line(DiffLineKind::Added, "2"),
                ]
            ),
        ]
    );
}

#[tokio::test]
async fn a_file_outside_the_change_has_no_diff() {
    let fixture = RepoFixture::new().await;
    let card = fixture
        .card_for(|repo| std::fs::write(repo.join("new.txt"), "x\n").unwrap())
        .await;
    for (card_id, index) in [(card, 1), (CardId::new(), 0)] {
        let input = MergeFileRequest { card_id, index };
        let error = crewdeck_core::merge_file_diff(&fixture.fixture.store, input)
            .await
            .unwrap_err();
        assert!(error.message.contains("not part of the change"));
    }
}

#[tokio::test]
async fn a_pull_request_card_shows_the_change_and_findings_of_the_commit_it_would_merge() {
    let fixture = RepoFixture::new().await;
    let base = fixture.head();
    std::fs::write(fixture.repo.path().join("kept.txt"), "one\n2\n").unwrap();
    commit(fixture.repo.path());
    let head = fixture.head();
    std::fs::write(fixture.repo.path().join("later.txt"), "later\n").unwrap();
    commit(fixture.repo.path());
    let later = fixture.head();
    let current = vec![finding(Some(2), "about the shown commit")];
    let inner = &fixture.fixture;
    inner
        .review(&head, ReviewVerdict::LooksGood, current.clone())
        .await;
    inner
        .review(
            &later,
            ReviewVerdict::LooksGood,
            vec![finding(None, "about newer work")],
        )
        .await;
    let writer = inner.store.writer();
    for writer in [writer.clone(), writer.on_second_target()] {
        let card = inner
            .pull_request_card_by(&writer, Some(&base), &head, None)
            .await;
        let review = crewdeck_core::merge_review(&inner.store, card)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((review.head.as_str(), review.reviewed), (&*head, true));
        assert_eq!(review.findings, current);
        assert_eq!(fixture.files(card).await.total, 1);
    }
    let card = inner.pull_request_card(Some(&base), &head, None).await;
    let files = fixture.files(card).await;
    assert_eq!((files.total, files.files[0].path.as_str()), (1, "kept.txt"));
    let input = MergeFileRequest {
        card_id: card,
        index: 0,
    };
    let diff = crewdeck_core::merge_file_diff(&inner.store, input)
        .await
        .unwrap();
    let added = diff
        .lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Added)
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>();
    assert_eq!(added, ["2"]);
}

#[tokio::test]
async fn a_commit_that_crewdeck_made_for_the_second_target_shows_the_review_of_the_task_commit() {
    const SECOND: &str = "test/integration";
    let fixture = RepoFixture::new().await;
    let (repo, inner) = (fixture.repo.path(), &fixture.fixture);
    let dirs = tempfile::tempdir().unwrap();
    let origin = dirs.path().join("origin.git");
    let origin = origin.to_str().unwrap();
    git(repo, &["init", "-q", "--bare", origin]);
    git(repo, &["remote", "add", "origin", origin]);
    git(
        repo,
        &["push", "-q", "origin", "main", "main:test/integration"],
    );
    for (name, value) in [
        ("user.name", "test"),
        ("user.email", "test@example.invalid"),
    ] {
        git(repo, &["config", name, value]);
    }
    std::fs::write(repo.join("kept.txt"), "one\n2\n").unwrap();
    commit(repo);
    let task_head = fixture.head();
    let findings = vec![finding(Some(2), "look at this before the merge")];
    inner
        .review(&task_head, ReviewVerdict::NeedsChanges, findings.clone())
        .await;
    let work = Git::new(repo, dirs.path().join("worktrees"))
        .second_work(&SecondTarget {
            task_id: inner.task,
            first: "main",
            second: SECOND,
            head: &task_head,
            delivered: None,
            on_own_branch: true,
            refused: None,
            message: "Fix it",
        })
        .await
        .unwrap();
    let SecondWork::Ready(own) = work else {
        unreachable!("the change fits");
    };
    assert_ne!(own.head, task_head);
    let by_hand = git(
        repo,
        &["commit-tree", "-p", "main", "-m", "solved", "main^{tree}"],
    );

    let writer = inner.store.writer().on_second_target();
    for (head, expected) in [(&own.head, Some(findings)), (&by_hand, None)] {
        writer
            .record_task_pull_request_opened(
                inner.task,
                OpenedPullRequest {
                    target: SECOND.to_owned(),
                    branch: "own".to_owned(),
                    head: head.clone(),
                    task_head: task_head.clone(),
                    draft: false,
                    url: "https://github.com/acme/demo/pull/1".to_owned(),
                    number: 1,
                },
            )
            .await
            .unwrap();
        let card = inner.pull_request_card_by(&writer, None, head, None).await;
        let review = crewdeck_core::merge_review(&inner.store, card)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&review.head, head);
        assert_eq!(review.reviewed, expected.is_some());
        assert_eq!(review.findings, expected.unwrap_or_default());
    }
}

#[tokio::test]
async fn a_pull_request_commit_that_is_not_here_is_named_and_an_ended_card_has_no_change() {
    let fixture = Fixture::new().await;
    let card = fixture.pull_request_card(None, "elsewhere", None).await;
    let error = crewdeck_core::merge_files(&fixture.store, card)
        .await
        .unwrap_err();
    assert!(
        error.message.contains("elsewhere") && error.message.contains("look at it on GitHub"),
        "{}",
        error.message
    );

    let card = fixture
        .pull_request_card(None, "elsewhere", Some(PullRequestEnd::Closed))
        .await;
    let review = crewdeck_core::merge_review(&fixture.store, card)
        .await
        .unwrap();
    assert_eq!(review, None);
}

#[tokio::test]
async fn a_shared_card_shows_the_combined_change_and_the_review_of_it() {
    let fixture = RepoFixture::new().await;
    let base = fixture.head();
    for name in ["one.txt", "two.txt"] {
        std::fs::write(fixture.repo.path().join(name), "x\n").unwrap();
        commit(fixture.repo.path());
    }
    let combined = fixture.head();
    let store = &fixture.fixture.store;
    let writer = store.writer();
    let first = fixture.fixture.task;
    let project_id = store
        .reader()
        .unwrap()
        .task(first)
        .unwrap()
        .unwrap()
        .project_id;
    let second = writer
        .create_task(project_id, "Second", "brief")
        .await
        .unwrap()
        .id;
    let findings = vec![finding(Some(3), "the two tasks disagree")];
    let new = NewMergeBatch {
        finish_mode: crewdeck_types::FinishMode::Land,
        change: CommitIntoTarget {
            project_id,
            base: "main".to_owned(),
            base_head: base,
            head: combined.clone(),
        },
        tasks: [first, second]
            .map(|task_id| BatchTask {
                task_id,
                branch: format!("branch-{task_id}"),
                head: format!("head-{task_id}"),
                left_out: None,
            })
            .to_vec(),
    };
    let batch = writer
        .open_merge_batch(new, "changed")
        .await
        .unwrap()
        .unwrap();
    fixture
        .fixture
        .review(&combined, ReviewVerdict::NeedsChanges, findings.clone())
        .await;
    let shape = CardShape::Decision {
        options: vec![DecisionOption {
            id: "land".to_owned(),
            label: "Land 2 tasks".to_owned(),
            recommended: false,
        }],
        answer: None,
        expired_at_ms: None,
    };
    let card = writer
        .post_merge_batch_card(batch.id, "Land together?", "body", shape)
        .await
        .unwrap()
        .unwrap();

    let review = crewdeck_core::merge_review(store, card.id)
        .await
        .unwrap()
        .unwrap();
    let files = fixture.files(card.id).await;

    assert_eq!((review.head, review.reviewed), (combined, true));
    assert_eq!(review.findings, findings);
    let paths = files.files.iter().map(|file| file.path.as_str());
    assert_eq!(paths.collect::<Vec<_>>(), ["one.txt", "two.txt"]);
}

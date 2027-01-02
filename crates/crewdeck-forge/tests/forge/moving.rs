use crewdeck_forge::MoveStep;
use crewdeck_git::{Claim, TaskWorktree};
use crewdeck_store::{AttachmentFile, BatchTask, NewMergeBatch, NewMovedTask};
use crewdeck_types::{
    InboxMessageBody, InboxRecipient, MovePreview, MoveResult, MoveView, MovedHere, MovedTasks,
    Project, RepoVisibility, SessionState, TaskState, ThroughGithub, WorkerLocation, moved_here,
    saved_start, unsettled_move,
};

use super::*;

#[path = "moving/direct.rs"]
mod direct;

const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

fn private_key(label: &str) -> String {
    format!("-----BEGIN {label}-----\nbm90IGEga2V5\n-----END {label}-----\n")
}

type Forged<'a> = (&'a [(&'a str, &'a str)], &'a [&'a str], &'a str);

struct Computer {
    repo: PathBuf,
    worktrees: PathBuf,
    store: Arc<Store>,
    forge: Forge,
    project: Project,
}

impl Computer {
    async fn new(fixture: &Fixture, name: &str) -> Self {
        let dir = fixture.state_path.with_file_name(name);
        fs::create_dir(&dir).unwrap();
        let repo = dir.join("repo");
        git(
            &dir,
            &argv![
                "clone",
                "-q",
                "-b",
                "main",
                "-c",
                format!("url.{}.insteadOf={ORIGIN}", fixture.remote.display()),
                "-c",
                "core.autocrlf=false",
                ORIGIN,
                repo.clone(),
            ],
        );
        git(&repo, &argv!["config", "user.name", "crewdeck test"]);
        git(
            &repo,
            &argv!["config", "user.email", "crewdeck@example.test"],
        );
        let store = Arc::new(Store::open(dir.join("crewdeck.db")).unwrap());
        let project = store
            .writer()
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        let worktrees = dir.join("worktrees");
        Self {
            forge: Forge::new(Arc::clone(&store), worktrees.clone())
                .with_gh_search_path(fixture.search_path.clone()),
            repo,
            worktrees,
            store,
            project,
        }
    }

    fn git(&self) -> Git {
        Git::new(self.repo.clone(), self.worktrees.clone())
    }

    async fn waiting(&self) -> MovedTasks {
        self.forge.moved_tasks().await.unwrap()
    }

    async fn open(&self, id: TaskId) -> crewdeck_forge::Result<Task> {
        self.forge
            .open_moved(self.project.id, id)
            .await
            .map(|(task, _)| task)
    }

    async fn start_work(&self, task: TaskId) -> TaskWorktree {
        let events = self.store.reader().unwrap().events(task).unwrap();
        self.git()
            .create_worktree_from_saved(task, saved_start(&events).unwrap())
            .await
            .unwrap()
    }

    fn tasks(&self) -> Vec<Task> {
        self.store.reader().unwrap().all_tasks().unwrap()
    }
}

impl Fixture {
    async fn moving_task(&self) -> (Task, TaskWorktree, String) {
        let (task, worktree, head) = self.task_with_worktree().await;
        self.start_builder(task.id, WorkerLocation::Local).await;
        (task, worktree, head)
    }

    async fn start_builder(&self, task: TaskId, location: WorkerLocation) -> AgentSessionId {
        let session = self
            .store
            .writer()
            .record_session(builder(task, location), "opening prompt".to_owned())
            .await
            .unwrap();
        session.id
    }

    async fn ready(&self, task: TaskId) -> MovePreview {
        match self.forge.move_view(task).await.unwrap() {
            MoveView::Ready { preview } => *preview,
            MoveView::Sent { repo } => panic!("already sent to {repo}"),
        }
    }

    async fn send(&self, task: TaskId) -> Task {
        let preview = self.ready(task).await;
        let step = self.forge.lock_for_move(task, true).await.unwrap();
        assert!(matches!(step, MoveStep::Locked { .. }), "{step:?}");
        let result = self
            .forge
            .send_move(task, step, Some(&preview.version))
            .await
            .unwrap();
        moved_task(result)
    }

    async fn refusal(&self, task: TaskId) -> String {
        let message = self.forge.move_view(task).await.unwrap_err().to_string();
        assert_eq!(self.moved_refs(), Vec::<String>::new());
        message
    }

    fn moved_refs(&self) -> Vec<String> {
        git(
            &self.remote,
            &argv!["for-each-ref", "--format=%(refname)", "refs/crewdeck"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    #[cfg(unix)]
    fn on_push(&self, command: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let hook = self.remote.join("hooks/pre-receive");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n{command}\nexit 1\n")).unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        hook
    }

    fn commit_from_the_far_future(&self, details: &str, parent: &str) -> String {
        let ordinary = self.commit_files(&[("task.json", details)], &[parent]);
        let raw = git(&self.repo, &argv!["cat-file", "commit", ordinary]);
        let raw = raw
            .lines()
            .map(|line| match line.strip_prefix("committer ") {
                Some(_) => "committer x <x@example.test> 99999999999999999 +0000",
                None => line,
            })
            .collect::<Vec<_>>()
            .join("\n");
        let file = self.state_path.with_file_name("far-commit");
        fs::write(&file, format!("{raw}\n")).unwrap();
        git(
            &self.repo,
            &argv!["hash-object", "-t", "commit", "--literally", "-w", file],
        )
    }

    fn pushed_branches(&self) -> Vec<String> {
        git(
            &self.remote,
            &argv!["for-each-ref", "--format=%(refname)", "refs/heads"],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    fn is_moving(&self, task: TaskId) -> bool {
        unsettled_move(&self.store.reader().unwrap().events(task).unwrap()).is_some()
    }

    fn push_from_outside(&self, id: TaskId, commit: &str) {
        git(
            &self.repo,
            &argv![
                "push",
                "-q",
                "origin",
                format!("{commit}:refs/crewdeck/moved/{id}")
            ],
        );
    }

    fn commit_files(&self, files: &[(&str, &str)], parents: &[&str]) -> String {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &argv!["init", "-q"]);
        let mut args = argv!["-c", "user.name=x", "-c", "user.email=x@example.test"];
        args.extend(argv!["commit", "-q", "-m", "forged"]);
        for (name, content) in files {
            write_file(dir.path(), name, content);
        }
        git(dir.path(), &argv!["add", "."]);
        git(dir.path(), &args);
        git(
            &self.repo,
            &argv!["fetch", "-q", dir.path().to_path_buf(), "HEAD"],
        );
        let tree = git(&self.repo, &argv!["rev-parse", "FETCH_HEAD^{tree}"]);
        let mut args = argv!["commit-tree", tree, "-m", "forged"];
        for parent in parents {
            args.extend(argv!["-p", *parent]);
        }
        git(&self.repo, &args)
    }
}

fn through_github(preview: &MovePreview) -> &ThroughGithub {
    match &preview.github {
        Some(github) => github,
        None => panic!("the preview does not go through GitHub"),
    }
}

fn moved_task(result: MoveResult) -> Task {
    match result {
        MoveResult::Moved { task } => *task,
        MoveResult::Changed { preview } => panic!("the work changed: {preview:?}"),
    }
}

fn builder(task: TaskId, worker_location: WorkerLocation) -> NewAgentSession {
    NewAgentSession {
        id: AgentSessionId::new(),
        task_id: task,
        agent: AgentKind::Claude,
        model: Some("opus".to_owned()),
        mode: None,
        acp_session_id: format!("builder-{}", AgentSessionId::new()),
        worktree_path: None,
        role: SessionRole::Builder,
        worker_location,
    }
}

#[tokio::test]
async fn a_task_moves_with_its_commits_edits_brief_report_answers_and_files() {
    let fixture = Fixture::new();
    let project = fixture.task().await.project_id;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message_with_files(
            project,
            "look".to_owned(),
            vec![AttachmentFile {
                name: "notes.md".to_owned(),
                content: b"remember the edge case\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let (task, _) = writer
        .create_task_from_message(
            project,
            "Fix the bug",
            "line one\n\nline two",
            message.id,
            None,
        )
        .await
        .unwrap();
    let far_git = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
    let worktree = far_git.create_worktree(task.id, "main").await.unwrap();
    write_file(&worktree.path, "feature.txt", "feature\n");
    git(&worktree.path, &argv!["add", "."]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "feature"]);
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    write_file(&worktree.path, "draft.txt", "half done\n");
    let session = fixture.start_builder(task.id, WorkerLocation::Local).await;
    writer
        .report_session_status(session, TaskState::Running, "half of it works".to_owned())
        .await
        .unwrap();
    let card = writer
        .emit_card(
            task.id,
            "Which store?",
            "<p>?</p>",
            CardShape::Decision {
                options: vec![crewdeck_types::DecisionOption {
                    id: "sqlite".to_owned(),
                    label: "SQLite".to_owned(),
                    recommended: true,
                }],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .unwrap();
    writer
        .answer_decision(card.id, "sqlite", Some("keep it small".to_owned()))
        .await
        .unwrap();
    let main_before = fixture.remote_branch_head("refs/heads/main");

    let preview = fixture.ready(task.id).await;

    assert_eq!(fixture.moved_refs(), Vec::<String>::new());
    assert_eq!(through_github(&preview).repo, "acme/demo");
    assert_eq!(through_github(&preview).visibility, RepoVisibility::Private);
    assert_eq!(preview.brief, "line one\n\nline two");
    assert_eq!(preview.report.as_deref(), Some("half of it works"));
    assert_eq!(preview.commits, ["feature"]);
    assert_eq!(preview.files, ["draft.txt", "feature.txt"]);
    assert!(preview.unfinished);
    assert_eq!(preview.attachments[0].name, "notes.md");
    assert_eq!(preview.answers[0].question, "Which store?");
    assert_eq!(preview.answers[0].answer, "SQLite");
    assert_eq!(preview.answers[0].note.as_deref(), Some("keep it small"));

    let moved = fixture.send(task.id).await;

    assert_eq!(moved.state, TaskState::Done);
    assert_eq!(
        fixture.moved_refs(),
        [through_github(&preview).reference.clone()]
    );
    assert_eq!(
        git(
            &fixture.remote,
            &argv![
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads",
                "refs/tags"
            ]
        ),
        "refs/heads/main"
    );
    assert_eq!(fixture.remote_branch_head("refs/heads/main"), main_before);
    assert!(!worktree.path.exists());
    let kept = Git::kept_ref(task.id);
    assert_eq!(
        git(&fixture.repo, &argv!["show", format!("{kept}:draft.txt")]),
        "half done"
    );
    assert_eq!(
        fixture.count(task.id, |kind| matches!(
            kind,
            TaskEventKind::MovedAway { .. }
        )),
        1
    );

    let there = Computer::new(&fixture, "there").await;
    let waiting = there.waiting().await;
    assert!(waiting.problems.is_empty(), "{:?}", waiting.problems);
    assert_eq!(waiting.tasks.len(), 1);
    assert_eq!(waiting.tasks[0].id, task.id);
    assert_eq!(waiting.tasks[0].title, "Fix the bug");
    assert!(waiting.tasks[0].unfinished);
    assert_eq!(waiting.tasks[0].attachments[0].name, "notes.md");

    let opened = there.open(task.id).await.unwrap();

    assert_eq!(
        (opened.title.as_str(), opened.brief.as_str()),
        ("Fix the bug", "line one\n\nline two")
    );
    assert_eq!(opened.state, TaskState::Queued);
    let reader = there.store.reader().unwrap();
    let events = reader.events(opened.id).unwrap();
    let arrived = moved_here(&events).unwrap();
    assert_eq!(arrived.saved.head, head);
    assert_eq!(arrived.report.as_deref(), Some("half of it works"));
    assert_eq!(arrived.answers, preview.answers);
    let files = reader.task_attachments(opened.id).unwrap();
    assert_eq!(
        reader.attachment_content(files[0].id).unwrap().unwrap(),
        b"remember the edge case\n"
    );
    let messages = reader
        .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
        .unwrap();
    assert_eq!(
        messages[0].body,
        InboxMessageBody::TaskStartedAgain { task_id: opened.id }
    );
    let arrived = there.start_work(opened.id).await;
    assert_eq!(
        fs::read_to_string(arrived.path.join("feature.txt")).unwrap(),
        "feature\n"
    );
    assert_eq!(
        fs::read_to_string(arrived.path.join("draft.txt")).unwrap(),
        "half done\n"
    );
    assert_eq!(git(&arrived.path, &argv!["rev-parse", "HEAD~1"]), head);

    assert!(there.waiting().await.tasks.is_empty());
    assert!(fixture.forge.moved_tasks().await.unwrap().tasks.is_empty());
    assert_eq!(there.open(task.id).await.unwrap().id, opened.id);
    assert_eq!(there.tasks().len(), 1);
}

#[tokio::test]
async fn work_that_changed_after_the_preview_is_shown_again_and_not_sent() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let unconfirmed = fixture.forge.lock_for_move(task.id, false).await;
    assert!(
        matches!(unconfirmed, Err(Error::MoveChanged)),
        "{unconfirmed:?}"
    );
    assert!(!fixture.is_moving(task.id));

    let mut seen = fixture.ready(task.id).await;
    for (before_lock, after_lock) in [(true, false), (false, true)] {
        let name = format!("late-{before_lock}.txt");
        if before_lock {
            write_file(&worktree.path, &name, "late\n");
        }
        let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
        assert!(fixture.is_moving(task.id));
        if after_lock {
            write_file(&worktree.path, &name, "late\n");
        }

        let result = fixture
            .forge
            .send_move(task.id, step, Some(&seen.version))
            .await
            .unwrap();

        let MoveResult::Changed { preview } = result else {
            panic!("work that nobody saw was sent: {result:?}");
        };
        assert!(preview.files.contains(&name), "{:?}", preview.files);
        assert!(!fixture.is_moving(task.id));
        assert!(worktree.path.join(&name).exists());
        assert_eq!(fixture.moved_refs(), Vec::<String>::new());
        seen = *preview;
    }

    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
    let result = fixture
        .forge
        .send_move(task.id, step, Some(&seen.version))
        .await
        .unwrap();
    assert_eq!(moved_task(result).state, TaskState::Done);
}

#[tokio::test]
async fn a_passing_change_during_the_stop_sends_what_the_user_saw() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.moving_task().await;
    let seen = fixture.ready(task.id).await;
    write_file(&worktree.path, "temporary.txt", "soon gone\n");
    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
    fs::remove_file(worktree.path.join("temporary.txt")).unwrap();

    let result = fixture
        .forge
        .send_move(task.id, step, Some(&seen.version))
        .await
        .unwrap();

    assert_eq!(moved_task(result).state, TaskState::Done);
    assert_eq!(
        git(
            &fixture.remote,
            &argv!["rev-parse", format!("{}^", through_github(&seen).reference)]
        ),
        head
    );
}

#[tokio::test]
async fn a_move_never_goes_to_another_repository_than_the_preview_names() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let elsewhere = "https://github.com/me/demo.git";
    let origin = |args: &[&str]| {
        let mut all = argv!["remote", "set-url"];
        all.extend(args.iter().map(OsString::from));
        git(&fixture.repo, &all);
    };

    origin(&["--push", "origin", elsewhere]);
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("another repository"), "{message}");
    let waiting = fixture.forge.moved_tasks().await.unwrap();
    assert!(
        waiting.problems[0].message.contains("another repository"),
        "{waiting:?}"
    );

    origin(&["--add", "--push", "origin", ORIGIN]);
    fixture.refusal(task.id).await;

    origin(&["--push", "--delete", "origin", "me/demo"]);
    let preview = fixture.ready(task.id).await;
    assert_eq!(through_github(&preview).repo, "acme/demo");

    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
    origin(&["--push", "origin", elsewhere]);
    let error = fixture
        .forge
        .send_move(task.id, step, Some(&preview.version))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("another repository"), "{error}");
    assert!(!fixture.is_moving(task.id));

    origin(&["--push", "origin", "git@github.com:acme/demo.git"]);
    fixture.ready(task.id).await;
    git(
        &fixture.repo,
        &argv!["config", "--unset-all", "remote.origin.pushurl"],
    );
    origin(&["--add", "origin", elsewhere]);
    fixture.refusal(task.id).await;
}

#[tokio::test]
async fn a_repository_that_changed_after_the_preview_is_shown_first() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let seen = fixture.ready(task.id).await;
    let other = "https://github.com/me/demo.git";
    git(&fixture.repo, &argv!["remote", "set-url", "origin", other]);
    git(
        &fixture.repo,
        &argv![
            "config",
            "--add",
            format!("url.{}.insteadOf", fixture.remote.display()),
            other
        ],
    );
    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();

    let result = fixture
        .forge
        .send_move(task.id, step, Some(&seen.version))
        .await
        .unwrap();

    assert!(
        matches!(&result, MoveResult::Changed { preview } if through_github(preview).repo == "me/demo"),
        "{result:?}"
    );
    assert_eq!(fixture.moved_refs(), Vec::<String>::new());
}

#[tokio::test]
async fn a_token_that_git_does_not_show_in_a_diff_still_stops_the_move() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".gitattributes", "*.snap -diff\n");
    write_file(&fixture.repo, "shared.snap", "start\n");
    git(&fixture.repo, &argv!["add", "."]);
    git(&fixture.repo, &argv!["commit", "-q", "-m", "snapshots"]);
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let (task, worktree, _) = fixture.moving_task().await;

    let picture = format!("\u{0}PNG\n{}\n", "pixels ".repeat(50_000));
    write_file(&worktree.path, "picture.png", &picture);
    fixture.ready(task.id).await;

    for name in ["page.snap", "picture.png"] {
        write_file(&worktree.path, name, &format!("\u{0}\nkey={TOKEN}\n"));
        if name.ends_with("snap") {
            write_file(&worktree.path, name, &format!("key={TOKEN}\n"));
        }
        let message = fixture.refusal(task.id).await;
        assert!(message.contains(name), "{message}");
        assert!(!message.contains(TOKEN), "{message}");
        fs::remove_file(worktree.path.join(name)).unwrap();
    }

    let commit_all = |dir: &Path, message: &str| {
        git(dir, &argv!["add", "--all"]);
        git(dir, &argv!["commit", "-q", "-m", message]);
    };
    write_file(&worktree.path, "shared.snap", "task\n");
    commit_all(&worktree.path, "task side");
    write_file(&fixture.repo, "shared.snap", "main\n");
    write_file(&fixture.repo, "known.txt", &format!("{TOKEN}\n"));
    commit_all(&fixture.repo, "main side");
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    git(
        &worktree.path,
        &argv!["merge", "-q", "--no-commit", "-s", "ours", "main"],
    );
    write_file(&worktree.path, "known.txt", &format!("{TOKEN}\n"));
    write_file(&worktree.path, "shared.snap", "both\n");
    commit_all(&worktree.path, "merge");
    fixture.ready(task.id).await;

    write_file(&worktree.path, "shared.snap", &format!("{TOKEN}\n"));
    git(&worktree.path, &argv!["add", "--all"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "--amend", "-m", "merge"],
    );
    for format in ["separate", "first-parent", "off"] {
        git(&fixture.repo, &argv!["config", "log.diffMerges", format]);
        let message = fixture.refusal(task.id).await;
        assert!(message.contains("shared.snap"), "{format}: {message}");
        assert!(!message.contains("known.txt"), "{format}: {message}");
    }
}

#[tokio::test]
async fn personal_git_settings_never_hide_a_secret_in_a_commit_without_a_parent() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let root = fixture.commit_files(&[("keys.txt", TOKEN), ("app/.env", "A=1\n")], &[]);
    let merge = git(
        &worktree.path,
        &argv![
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            "HEAD",
            "-p",
            root,
            "-m",
            "merge"
        ],
    );
    git(&worktree.path, &argv!["reset", "-q", "--hard", merge]);
    git(&fixture.repo, &argv!["config", "log.showRoot", "false"]);

    let message = fixture.refusal(task.id).await;

    assert!(message.contains("keys.txt"), "{message}");
    assert!(message.contains("app/.env"), "{message}");
}

#[tokio::test]
async fn personal_git_settings_do_not_change_what_the_preview_shows() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "sample.txt", &format!("{TOKEN}\n"));
    git(&fixture.repo, &argv!["add", "."]);
    git(&fixture.repo, &argv!["commit", "-q", "-m", "sample"]);
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let (task, worktree, _) = fixture.moving_task().await;
    git(
        &worktree.path,
        &argv!["mv", "sample.txt", "renamed-sample.txt"],
    );
    git(&worktree.path, &argv!["commit", "-q", "-m", "caf\u{e9}"]);
    for (name, value) in [
        ("i18n.logOutputEncoding", "ISO-8859-1"),
        ("diff.renames", "false"),
    ] {
        git(&fixture.repo, &argv!["config", name, value]);
        let preview = fixture.ready(task.id).await;
        assert_eq!(preview.commits, ["caf\u{e9}", "feature"], "{name}");
        assert_eq!(
            preview.files,
            ["feature.txt", "renamed-sample.txt", "sample.txt"],
            "{name}"
        );
        git(&fixture.repo, &argv!["config", "--unset", name]);
    }
}

#[tokio::test]
async fn files_that_only_earlier_commits_hold_are_shown_because_they_are_sent() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let commit_all = |message: &str| {
        git(&worktree.path, &argv!["add", "--all"]);
        git(&worktree.path, &argv!["commit", "-q", "-m", message]);
    };
    write_file(&worktree.path, "customers.csv", "name\n");
    write_file(&worktree.path, "initial.txt", "changed\n");
    commit_all("add");
    fs::remove_file(worktree.path.join("customers.csv")).unwrap();
    write_file(&worktree.path, "initial.txt", "initial\n");
    commit_all("take back");

    let preview = fixture.ready(task.id).await;

    assert_eq!(preview.files, ["feature.txt"]);
    assert_eq!(preview.earlier_files, ["customers.csv", "initial.txt"]);
    fixture.send(task.id).await;
    let sent = git(
        &fixture.remote,
        &argv![
            "log",
            "--name-only",
            "--diff-filter=A",
            "--format=",
            through_github(&preview).reference.clone()
        ],
    );
    assert!(sent.lines().any(|name| name == "customers.csv"), "{sent}");
}

#[tokio::test]
async fn a_token_in_a_commit_message_stops_the_move_and_whole_messages_are_shown() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let commit = |message: &str| {
        let mut args = argv!["commit", "-q", "--allow-empty", "-m"];
        args.push(message.into());
        git(&worktree.path, &args);
    };
    commit(&format!("try it\n\ntested with {TOKEN}"));
    let id = git(&worktree.path, &argv!["rev-parse", "--short", "HEAD"]);
    commit("later");

    let message = fixture.refusal(task.id).await;

    assert!(message.contains(&id), "{message}");
    assert!(!message.contains(TOKEN), "{message}");

    git(&worktree.path, &argv!["reset", "-q", "--soft", "HEAD~2"]);
    commit("try it\n\ntested by hand\non two computers");
    assert_eq!(
        fixture.ready(task.id).await.commits[0],
        "try it\n\ntested by hand\non two computers"
    );
}

#[tokio::test]
async fn work_that_holds_a_secret_is_never_sent() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    for (name, content) in [
        ("app/.env", "A=1\n".to_owned()),
        ("keys/id_ed25519", "key\n".to_owned()),
        ("keys/server.pem", "key\n".to_owned()),
        ("keys/deploy", private_key("OPENSSH PRIVATE KEY")),
        ("keys/signing.txt", private_key("PGP PRIVATE KEY BLOCK")),
    ] {
        write_file(&worktree.path, name, &content);
        let message = fixture.refusal(task.id).await;
        assert!(message.contains(name), "{message}");
        fs::remove_file(worktree.path.join(name)).unwrap();
    }

    write_file(&worktree.path, "config.txt", &format!("key={TOKEN}\n"));
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("config.txt"), "{message}");
    assert!(!message.contains(TOKEN), "{message}");

    git(&worktree.path, &argv!["add", "config.txt"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "oops"]);
    git(&worktree.path, &argv!["rm", "-q", "config.txt"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "take it out"]);
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("config.txt"), "{message}");
}

#[tokio::test]
async fn public_keys_and_certificates_move_with_the_work() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    write_file(&worktree.path, "id_ed25519.pub", "ssh-ed25519 AAAA me\n");
    write_file(&worktree.path, "server.crt", &private_key("CERTIFICATE"));

    assert_eq!(fixture.send(task.id).await.state, TaskState::Done);
}

#[tokio::test]
async fn taking_out_a_secret_that_origin_already_has_can_move() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".env", &format!("KEY={TOKEN}\n"));
    git(&fixture.repo, &argv!["add", "-f", ".env"]);
    git(&fixture.repo, &argv!["commit", "-q", "-m", "old mistake"]);
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let (task, worktree, _) = fixture.moving_task().await;
    git(&worktree.path, &argv!["rm", "-q", ".env"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "-m", "remove the key"],
    );

    assert_eq!(fixture.send(task.id).await.state, TaskState::Done);
}

#[tokio::test]
async fn private_words_and_files_stay_on_this_computer() {
    let fixture = Fixture::new();
    let project = fixture.task().await.project_id;
    let writer = fixture.store.writer();
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap();
    let files = [
        ("keys.txt", format!("key {TOKEN}\n")),
        (".env", "DB_PASSWORD=hunter2\n".to_owned()),
        ("deploy.txt", private_key("RSA PRIVATE KEY")),
        ("plan.txt", "a plan\n".to_owned()),
    ];
    let message = writer
        .post_user_message_with_files(
            project,
            "look".to_owned(),
            files
                .into_iter()
                .map(|(name, content)| AttachmentFile {
                    name: name.to_owned(),
                    content: content.into_bytes(),
                })
                .collect(),
        )
        .await
        .unwrap();
    let (task, _) = writer
        .create_task_from_message(
            project,
            format!("Use {TOKEN}"),
            format!("Look in {home}/app\nand use {TOKEN}\nplease"),
            message.id,
            None,
        )
        .await
        .unwrap();
    Git::new(fixture.repo.clone(), fixture.worktrees.clone())
        .create_worktree(task.id, "main")
        .await
        .unwrap();
    fixture.start_builder(task.id, WorkerLocation::Local).await;

    let preview = fixture.ready(task.id).await;

    assert_eq!(preview.title, "Use [removed]");
    assert_eq!(
        preview.brief,
        "Look in [removed]\nand use [removed]\nplease"
    );
    assert_eq!(preview.attachments.len(), 1);
    assert_eq!(preview.attachments[0].name, "plan.txt");
    let left_out = preview
        .left_out
        .iter()
        .map(|file| (file.name.as_str(), file.reason.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(
        left_out,
        [
            ("keys.txt", "it seems to hold a key or token"),
            (".env", "its name suggests that it holds secrets"),
            ("deploy.txt", "it seems to hold a key or token"),
        ]
    );
    fixture.send(task.id).await;
    let sent = git(
        &fixture.remote,
        &argv![
            "log",
            "-p",
            "--format=%B",
            through_github(&preview).reference.clone()
        ],
    );
    assert!(!sent.contains(TOKEN) && !sent.contains(&home), "{sent}");
    assert!(sent.contains("a plan"), "{sent}");
    assert!(!sent.contains("hunter2"), "{sent}");
}

#[tokio::test]
async fn the_preview_says_who_can_read_the_repository() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    for (answer, expected) in [
        ("PUBLIC", RepoVisibility::Public),
        ("PRIVATE", RepoVisibility::Private),
        ("INTERNAL", RepoVisibility::Internal),
        ("NEW", RepoVisibility::Unknown),
    ] {
        fixture.set("repository", json!({ "visibility": answer }));
        assert_eq!(
            through_github(&fixture.ready(task.id).await).visibility,
            expected
        );
    }
    fixture.set("fail", json!({ "repo view": "not signed in" }));
    assert_eq!(
        through_github(&fixture.ready(task.id).await).visibility,
        RepoVisibility::Unknown
    );
    fixture.set("fail", json!({}));
    fixture.set("repository", json!({ "viewerPermission": "READ" }));
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("may not push to acme/demo"), "{message}");
}

#[tokio::test]
async fn a_task_that_cannot_move_says_why() {
    let fixture = Fixture::new();
    let task = fixture.task().await;
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("no crewmate has started"), "{message}");

    fixture.start_builder(task.id, WorkerLocation::Cloud).await;
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("Devin's cloud"), "{message}");

    git(
        &fixture.repo,
        &argv![
            "remote",
            "set-url",
            "origin",
            "https://example.test/acme/demo.git"
        ],
    );
    let message = fixture.refusal(task.id).await;
    assert!(
        message.contains("not a repository on github.com"),
        "{message}"
    );

    fixture
        .store
        .writer()
        .transition_task(task.id, TaskState::Cancelled, None)
        .await
        .unwrap();
    git(&fixture.repo, &argv!["remote", "set-url", "origin", ORIGIN]);
    let message = fixture.refusal(task.id).await;
    assert!(message.contains("already cancelled"), "{message}");
}

#[tokio::test]
async fn a_task_with_a_pull_request_or_unpushed_base_commits_does_not_move() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.moving_task().await;
    git(
        &fixture.repo,
        &argv!["commit", "-q", "--allow-empty", "-m", "only here"],
    );
    let ahead = fixture
        .store
        .writer()
        .create_task(task.project_id, "Second", "brief")
        .await
        .unwrap();
    Git::new(fixture.repo.clone(), fixture.worktrees.clone())
        .create_worktree(ahead.id, "main")
        .await
        .unwrap();
    let message = fixture.refusal(ahead.id).await;
    assert!(message.contains("main"), "{message}");

    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    fixture.forge.open_pr(task.id, &head).await.unwrap();
    let message = fixture.refusal(task.id).await;
    assert!(message.contains(PR_URL), "{message}");
}

#[tokio::test]
async fn a_task_that_is_moving_or_moved_gets_no_pull_request() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.moving_task().await;
    let seen = fixture.ready(task.id).await;
    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();

    let refused = fixture.forge.open_pr(task.id, &head).await;

    assert!(
        matches!(
            refused,
            Err(Error::Store(crewdeck_store::Error::TaskMoving(id))) if id == task.id
        ),
        "{refused:?}"
    );
    assert_eq!(fixture.pushed_branches(), ["refs/heads/main"]);
    assert_eq!(fixture.state()["prs"].as_array().map_or(0, Vec::len), 0);

    let result = fixture
        .forge
        .send_move(task.id, step, Some(&seen.version))
        .await
        .unwrap();
    assert_eq!(moved_task(result).state, TaskState::Done);
    let refused = fixture.forge.open_pr(task.id, &head).await.unwrap_err();
    assert!(refused.to_string().contains("already moved"), "{refused}");
    assert_eq!(fixture.pushed_branches(), ["refs/heads/main"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_move_waits_for_a_pull_request_that_is_being_opened_and_is_then_refused() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.moving_task().await;
    let started = fixture.state_path.with_file_name("push-started");
    let release = fixture.state_path.with_file_name("push-release");
    fixture.on_push(&format!(
        "touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done; exit 0",
        started.display(),
        release.display()
    ));
    let assistant = Forge::new(Arc::clone(&fixture.store), fixture.worktrees.clone())
        .with_gh_search_path(fixture.search_path.clone())
        .with_read_delay(Duration::from_millis(1));
    let opening = tokio::spawn(async move { assistant.open_pr(task.id, &head).await });
    tokio::time::timeout(Duration::from_secs(20), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let mover = fixture.forge.clone();
    let mut locking = tokio::spawn(async move { mover.lock_for_move(task.id, true).await });
    let early = tokio::time::timeout(Duration::from_secs(1), &mut locking).await;
    fs::write(&release, "").unwrap();

    assert!(
        early.is_err(),
        "the move did not wait for the push: {early:?}"
    );
    opening.await.unwrap().unwrap();
    let refused = locking.await.unwrap().unwrap_err().to_string();
    assert!(refused.contains(PR_URL), "{refused}");
    assert!(!fixture.is_moving(task.id));
}

#[tokio::test]
async fn a_task_that_landed_here_does_not_move_before_it_is_closed() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.moving_task().await;
    let writer = fixture.store.writer();
    let details = |base_head: String| crewdeck_store::LocalMergeCardDetails {
        branch: format!("crewdeck/task/{}", task.id),
        base: "main".to_owned(),
        base_head,
        head: head.clone(),
    };
    let main = git(&fixture.repo, &argv!["rev-parse", "main"]);
    let shape = || CardShape::Decision {
        options: vec![crewdeck_types::DecisionOption {
            id: "land".to_owned(),
            label: "Land".to_owned(),
            recommended: true,
        }],
        answer: None,
        expired_at_ms: None,
    };
    let card = writer
        .emit_local_merge_card(task.id, "Merge?", "", shape(), details(main.clone()))
        .await
        .unwrap();
    fixture.ready(task.id).await;
    writer.answer_decision(card.id, "land", None).await.unwrap();
    let landed = crewdeck_store::LocalMergeDetails {
        branch: format!("crewdeck/task/{}", task.id),
        base: "main".to_owned(),
        head: head.clone(),
    };

    let before = fixture.forge.lock_for_move(task.id, true).await;
    writer
        .record_local_merged(task.id, card.id, landed)
        .await
        .unwrap();
    let after = fixture.forge.lock_for_move(task.id, true).await;

    for refused in [before, after] {
        let message = refused.unwrap_err().to_string();
        assert!(message.contains("still being carried out"), "{message}");
    }
    assert!(!fixture.is_moving(task.id));

    writer
        .emit_local_merge_card(task.id, "Merge again?", "", shape(), details(main))
        .await
        .unwrap();
    fixture.forge.lock_for_move(task.id, true).await.unwrap();
}

#[tokio::test]
async fn a_moving_task_takes_no_new_crewmate_no_card_answer_and_no_other_ending() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let writer = fixture.store.writer();
    let card = writer
        .emit_card(
            task.id,
            "Which?",
            "",
            CardShape::Decision {
                options: vec![crewdeck_types::DecisionOption {
                    id: "a".to_owned(),
                    label: "A".to_owned(),
                    recommended: false,
                }],
                answer: None,
                expired_at_ms: None,
            },
        )
        .await
        .unwrap();
    let sessions = fixture.store.reader().unwrap().sessions(task.id).unwrap();
    for session in sessions {
        writer
            .set_session_state(session.id, SessionState::Closed, None)
            .await
            .unwrap();
    }
    fixture.forge.lock_for_move(task.id, true).await.unwrap();

    let spawned = writer
        .record_session(builder(task.id, WorkerLocation::Local), "go".to_owned())
        .await;
    assert!(
        matches!(spawned, Err(crewdeck_store::Error::TaskMoving(id)) if id == task.id),
        "{spawned:?}"
    );
    let answered = writer.answer_decision(card.id, "a", None).await;
    assert!(
        matches!(answered, Err(crewdeck_store::Error::TaskMoving(_))),
        "{answered:?}"
    );
    let settled = writer
        .settle_task(
            task.id,
            TaskState::Cancelled,
            "not needed".to_owned(),
            "Cancelled".to_owned(),
            String::new(),
        )
        .await;
    assert!(
        matches!(settled, Err(crewdeck_store::Error::TaskMoving(_))),
        "{settled:?}"
    );

    fixture.forge.unlock_move(task.id, "stopped").await.unwrap();
    writer.answer_decision(card.id, "a", None).await.unwrap();
    writer
        .record_session(builder(task.id, WorkerLocation::Local), "go".to_owned())
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_push_that_github_refuses_leaves_the_task_open_here() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let preview = fixture.ready(task.id).await;
    let hook = fixture.on_push("true");
    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();

    fixture
        .forge
        .send_move(task.id, step, Some(&preview.version))
        .await
        .unwrap_err();

    assert!(!fixture.is_moving(task.id));
    assert!(worktree.path.exists());
    assert_eq!(fixture.moved_refs(), Vec::<String>::new());
    fs::remove_file(hook).unwrap();
    assert_eq!(fixture.send(task.id).await.state, TaskState::Done);
}

#[cfg(unix)]
#[tokio::test]
async fn a_move_with_an_unknown_result_stays_locked_until_github_answers() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let preview = fixture.ready(task.id).await;
    let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
    let away = fixture.remote.with_extension("away");
    fixture.on_push(&format!(
        "mv '{}' '{}'",
        fixture.remote.display(),
        away.display()
    ));

    let error = fixture
        .forge
        .send_move(task.id, step, Some(&preview.version))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::MoveUnclear(_)), "{error:?}");
    assert!(fixture.is_moving(task.id));
    fixture.forge.move_view(task.id).await.unwrap_err();
    assert!(fixture.is_moving(task.id));
    fs::rename(&away, &fixture.remote).unwrap();
    fs::remove_file(fixture.remote.join("hooks/pre-receive")).unwrap();
    fixture.ready(task.id).await;
    assert!(!fixture.is_moving(task.id));
}

#[tokio::test]
async fn a_move_that_stopped_after_the_push_is_finished_later() {
    for opened_meanwhile in [false, true] {
        let fixture = Fixture::new();
        let (task, worktree, _) = fixture.moving_task().await;
        fixture.forge.lock_for_move(task.id, true).await.unwrap();
        let events = fixture.store.reader().unwrap().events(task.id).unwrap();
        let commit = unsettled_move(&events).unwrap().commit.clone();
        let git_repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
        git_repo.push_move(task.id, &commit).await.unwrap();
        if opened_meanwhile {
            Computer::new(&fixture, "there")
                .await
                .open(task.id)
                .await
                .unwrap();
        }

        let view = fixture.forge.move_view(task.id).await.unwrap();
        assert!(matches!(view, MoveView::Sent { .. }), "{view:?}");
        let step = fixture.forge.lock_for_move(task.id, false).await.unwrap();
        assert_eq!(step, MoveStep::AlreadySent);
        let moved = moved_task(fixture.forge.send_move(task.id, step, None).await.unwrap());

        assert_eq!(moved.state, TaskState::Done);
        assert!(!worktree.path.exists());
        assert_eq!(fixture.moved_refs().len(), 1);
    }
}

#[tokio::test]
async fn an_earlier_version_on_github_never_counts_as_this_move() {
    for opened_meanwhile in [false, true] {
        let fixture = Fixture::new();
        let (task, worktree, _) = fixture.moving_task().await;
        let locked_commit = || {
            let events = fixture.store.reader().unwrap().events(task.id).unwrap();
            unsettled_move(&events).unwrap().commit.clone()
        };
        fixture.forge.lock_for_move(task.id, true).await.unwrap();
        let given_up = locked_commit();
        fixture
            .forge
            .unlock_move(task.id, "timed out")
            .await
            .unwrap();
        let git_repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
        git_repo.push_move(task.id, &given_up).await.unwrap();
        let there = Computer::new(&fixture, "there").await;
        if opened_meanwhile {
            there.open(task.id).await.unwrap();
        }
        let reference = Git::moved_ref(task.id);
        let on_github = fixture.remote_branch_head(&reference);
        write_file(&worktree.path, "newer.txt", "newer work\n");

        let preview = fixture.ready(task.id).await;
        let step = fixture.forge.lock_for_move(task.id, true).await.unwrap();
        let refused = fixture
            .forge
            .send_move(task.id, step, Some(&preview.version))
            .await
            .unwrap_err()
            .to_string();

        assert!(refused.contains("earlier version"), "{refused}");
        assert!(!fixture.is_moving(task.id));

        fixture.forge.lock_for_move(task.id, true).await.unwrap();
        let refused = fixture.forge.move_view(task.id).await.unwrap_err();

        assert!(refused.to_string().contains("earlier version"), "{refused}");
        assert!(!fixture.is_moving(task.id));
        assert!(worktree.path.join("newer.txt").exists());
        assert_eq!(fixture.remote_branch_head(&reference), on_github);

        git(
            &fixture.repo,
            &argv!["push", "-q", "origin", "--delete", reference.clone()],
        );
        assert_eq!(fixture.send(task.id).await.state, TaskState::Done);
        let sent = git(
            &fixture.remote,
            &argv!["show", format!("{reference}^:newer.txt")],
        );
        assert_eq!(sent, "newer work");

        let earlier = there.tasks();
        assert_eq!(earlier.len(), usize::from(opened_meanwhile));
        assert_eq!(there.waiting().await.tasks[0].id, task.id);
        let arrived = there.git().arrived_tasks().await.unwrap();
        let claim = there.git().claim_move(task.id, &arrived[0].commit).await;
        assert_eq!(claim.unwrap(), Claim::Ours);
        assert_eq!(there.waiting().await.tasks[0].id, task.id);
        let newer = there.open(task.id).await.unwrap();
        assert!(earlier.iter().all(|task| task.id != newer.id));
        let worktree = there.start_work(newer.id).await;
        assert!(worktree.path.join("newer.txt").exists());
        assert_eq!(there.open(task.id).await.unwrap().id, newer.id);
        assert_eq!(there.waiting().await, MovedTasks::default());
        assert_eq!(there.tasks().len(), earlier.len() + 1);
        for task in earlier {
            let worktree = there.start_work(task.id).await;
            assert!(!worktree.path.join("newer.txt").exists());
        }
    }
}

#[tokio::test]
async fn a_version_with_only_a_newer_report_is_not_the_opened_one() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    fixture.send(task.id).await;
    let there = Computer::new(&fixture, "there").await;
    let opened = there.open(task.id).await.unwrap();
    let events = there.store.reader().unwrap().events(opened.id).unwrap();
    let version = moved_here(&events).unwrap().clone();
    let open = async |moved: &MovedHere| {
        there
            .store
            .writer()
            .open_moved_task(NewMovedTask {
                project_id: there.project.id,
                title: "Fix the bug".to_owned(),
                brief: String::new(),
                moved: moved.clone(),
                files: Vec::new(),
            })
            .await
            .unwrap()
    };

    let (same, created) = open(&version).await;
    assert_eq!((same.id, created), (opened.id, false));

    let newer = MovedHere {
        report: Some("tests pass".to_owned()),
        ..version
    };
    let (other, created) = open(&newer).await;
    assert!(created);
    assert_ne!(other.id, opened.id);
    assert_eq!(open(&newer).await.0.id, other.id);
}

#[cfg(unix)]
#[tokio::test]
async fn a_transfer_that_is_given_up_ends_its_helpers_too() {
    use std::io::{BufRead, BufReader, Read};

    let fixture = Fixture::new();
    let (task, _, head) = fixture.moving_task().await;
    let pipe = fixture.state_path.with_file_name("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    fixture.on_push(&format!(
        "exec 9>'{}'; echo started >&9; sleep 5; echo finished >&9; exit 0",
        pipe.display()
    ));
    let started = tokio::task::spawn_blocking(move || {
        let mut said = BufReader::new(fs::File::open(pipe).unwrap());
        let mut line = String::new();
        said.read_line(&mut line).unwrap();
        (said, line)
    });
    let git_repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());

    let (mut said, line) = tokio::select! {
        pushed = git_repo.push_move(task.id, &head) => panic!("the push ended: {pushed:?}"),
        started = started => started.unwrap(),
    };

    assert_eq!(line, "started\n");
    let rest = tokio::task::spawn_blocking(move || {
        let mut rest = String::new();
        said.read_to_string(&mut rest).unwrap();
        rest
    });
    assert_eq!(rest.await.unwrap(), "");
    assert_eq!(fixture.moved_refs(), Vec::<String>::new());
}

#[tokio::test]
async fn only_one_computer_opens_a_task_and_its_words_leave_github() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    fixture.send(task.id).await;
    let first = Computer::new(&fixture, "first").await;
    let second = Computer::new(&fixture, "second").await;
    assert_eq!(first.waiting().await.tasks.len(), 1);
    assert_eq!(second.waiting().await.tasks.len(), 1);

    let (one, two) = tokio::join!(first.open(task.id), second.open(task.id));

    let (winner, refused) = match (one, two) {
        (Ok(_), Err(error)) => (&first, error),
        (Err(error), Ok(_)) => (&second, error),
        other => panic!("exactly one computer opens the task: {other:?}"),
    };
    assert!(
        refused.to_string().contains("another computer opened it"),
        "{refused}"
    );
    assert_eq!(winner.tasks().len(), 1);
    assert_eq!(first.tasks().len() + second.tasks().len(), 1);
    assert_eq!(
        git(
            &fixture.remote,
            &argv!["ls-tree", "-r", "--name-only", Git::moved_ref(task.id)]
        ),
        "opened"
    );
    assert!(first.waiting().await.tasks.is_empty());
    assert!(second.waiting().await.tasks.is_empty());
}

#[tokio::test]
async fn an_opening_that_stopped_halfway_is_finished_by_the_same_computer() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    fixture.send(task.id).await;
    let there = Computer::new(&fixture, "there").await;
    let arrived = there.git().arrived_tasks().await.unwrap();
    let claim = there
        .git()
        .claim_move(task.id, &arrived[0].commit)
        .await
        .unwrap();
    assert_eq!(claim, Claim::Ours);
    let other = Computer::new(&fixture, "other").await;
    assert!(other.waiting().await.tasks.is_empty());
    assert_eq!(there.waiting().await.tasks[0].title, "Fix the bug");

    let opened = there.open(task.id).await.unwrap();

    assert_eq!(opened.title, "Fix the bug");
    assert_eq!(there.tasks().len(), 1);
}

#[tokio::test]
async fn an_opened_task_that_never_started_can_be_opened_again() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    fixture.send(task.id).await;
    let there = Computer::new(&fixture, "there").await;
    let first = there.open(task.id).await.unwrap();
    there
        .store
        .writer()
        .transition_task(first.id, TaskState::Cancelled, None)
        .await
        .unwrap();

    assert_eq!(there.waiting().await.tasks.len(), 1);
    let second = there.open(task.id).await.unwrap();

    assert_ne!(first.id, second.id);
    there.start_work(second.id).await;
}

#[tokio::test]
async fn a_computer_that_is_behind_is_asked_to_pull_and_claims_nothing() {
    let fixture = Fixture::new();
    let there = Computer::new(&fixture, "there").await;
    git(
        &fixture.repo,
        &argv!["commit", "-q", "--allow-empty", "-m", "newer"],
    );
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let (task, _, _) = fixture.moving_task().await;
    fixture.send(task.id).await;

    let error = there.open(task.id).await.unwrap_err();

    assert!(
        error.to_string().contains("pull `main` here first"),
        "{error}"
    );
    git(&there.repo, &argv!["checkout", "-q", "-b", "other"]);
    git(&there.repo, &argv!["branch", "-q", "-D", "main"]);
    let error = there.open(task.id).await.unwrap_err();
    assert!(
        error.to_string().contains("git branch main origin/main"),
        "{error}"
    );
    assert!(there.tasks().is_empty());
    git(&there.repo, &argv!["fetch", "-q"]);
    git(&there.repo, &argv!["branch", "main", "origin/main"]);
    there.open(task.id).await.unwrap();
}

#[tokio::test]
async fn a_task_can_be_taken_back_and_keeps_its_earlier_words() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let session = fixture.store.reader().unwrap().sessions(task.id).unwrap()[0].id;
    fixture
        .store
        .writer()
        .report_session_status(session, TaskState::Running, "first report".to_owned())
        .await
        .unwrap();
    fixture.send(task.id).await;

    let (back, created) = fixture
        .forge
        .open_moved(task.project_id, task.id)
        .await
        .unwrap();

    assert!(created);
    let record = fixture
        .store
        .reader()
        .unwrap()
        .task_record(task.id)
        .unwrap()
        .unwrap();
    assert_eq!(record.started_again_as, [back.id]);
    let events = fixture.store.reader().unwrap().events(back.id).unwrap();
    Git::new(fixture.repo.clone(), fixture.worktrees.clone())
        .create_worktree_from_saved(back.id, saved_start(&events).unwrap())
        .await
        .unwrap();
    assert_eq!(
        fixture.ready(back.id).await.report.as_deref(),
        Some("first report")
    );
}

#[tokio::test]
async fn the_newest_report_of_any_builder_moves_and_never_one_of_a_reviewer() {
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let (task, _, head) = fixture.task_with_worktree().await;
    let first = fixture.start_builder(task.id, WorkerLocation::Local).await;
    writer
        .report_session_status(first, TaskState::Running, "parser done".to_owned())
        .await
        .unwrap();
    writer
        .set_session_state(first, SessionState::Closed, None)
        .await
        .unwrap();
    fixture.start_builder(task.id, WorkerLocation::Local).await;
    let reviewer = writer
        .record_review_session(
            NewAgentSession {
                agent: AgentKind::Devin,
                model: Some("swe".to_owned()),
                role: SessionRole::Reviewer,
                ..builder(task.id, WorkerLocation::Local)
            },
            ReviewRequest {
                head,
                base: "main".to_owned(),
                builder_model: Some("opus".to_owned()),
                reviewer_model: "swe".to_owned(),
                asked_model: None,
            },
        )
        .await
        .unwrap();
    writer
        .post_crew_report(InboxRecipient::Assistant, reviewer.id, "words of a review")
        .await
        .unwrap();

    assert_eq!(
        fixture.ready(task.id).await.report.as_deref(),
        Some("parser done")
    );

    fixture.send(task.id).await;
    let (back, _) = fixture
        .forge
        .open_moved(task.project_id, task.id)
        .await
        .unwrap();
    let events = fixture.store.reader().unwrap().events(back.id).unwrap();
    Git::new(fixture.repo.clone(), fixture.worktrees.clone())
        .create_worktree_from_saved(back.id, saved_start(&events).unwrap())
        .await
        .unwrap();
    let third = fixture.start_builder(back.id, WorkerLocation::Local).await;
    writer
        .report_session_status(third, TaskState::Running, "tests pass".to_owned())
        .await
        .unwrap();
    writer
        .set_session_state(third, SessionState::Closed, None)
        .await
        .unwrap();
    let fourth = fixture.start_builder(back.id, WorkerLocation::Local).await;

    assert_eq!(
        fixture.ready(back.id).await.report.as_deref(),
        Some("tests pass")
    );

    writer
        .post_crew_report(InboxRecipient::Assistant, fourth, "docs written")
        .await
        .unwrap();
    assert_eq!(
        fixture.ready(back.id).await.report.as_deref(),
        Some("Last status report:\ntests pass\n\nLater message:\ndocs written")
    );
}

#[tokio::test]
async fn a_text_without_news_never_replaces_the_last_status_report() {
    const FILLER: &str = "The crewmate's turn ended (end turn) without a reply.";
    let fixture = Fixture::new();
    let writer = fixture.store.writer();
    let (task, _, _) = fixture.moving_task().await;
    let session = fixture.store.reader().unwrap().sessions(task.id).unwrap()[0].id;
    let say = async |session, text: &str| {
        writer
            .post_crew_report(InboxRecipient::Assistant, session, text)
            .await
            .unwrap();
    };
    let report = async |text: &str| {
        writer
            .report_session_status(session, TaskState::Running, text.to_owned())
            .await
            .unwrap();
    };

    say(session, "only a message").await;
    let sent = fixture.ready(task.id).await.report.unwrap();
    assert_eq!(sent, "only a message");

    report("parser done").await;
    let sent = fixture.ready(task.id).await.report.unwrap();
    assert_eq!(sent, "parser done");

    say(session, "parser done").await;
    let sent = fixture.ready(task.id).await.report.unwrap();
    assert_eq!(sent, "parser done");

    let status = format!("tests fail with {TOKEN}");
    report(&status).await;
    say(session, &format!("{}the {TOKEN} end", "x ".repeat(5_000))).await;
    let sent = fixture.ready(task.id).await.report.unwrap();
    assert!(
        sent.starts_with("Last status report:\ntests fail with [removed]\n\nLater message:\n"),
        "{sent}"
    );
    assert!(sent.ends_with("x the [removed] end"), "{sent}");
    assert_eq!(sent.chars().count(), 8_000);

    report("parser done").await;
    say(session, FILLER).await;
    let both = format!("Last status report:\nparser done\n\nLater message:\n{FILLER}");
    assert_eq!(fixture.ready(task.id).await.report.unwrap(), both);

    fixture.send(task.id).await;
    let there = Computer::new(&fixture, "there").await;
    assert_eq!(there.waiting().await.tasks[0].report.as_ref(), Some(&both));
    let opened = there.open(task.id).await.unwrap();
    there.start_work(opened.id).await;
    let events = there.store.reader().unwrap().events(opened.id).unwrap();
    assert_eq!(moved_here(&events).unwrap().report.as_ref(), Some(&both));
    let session = there
        .store
        .writer()
        .record_session(builder(opened.id, WorkerLocation::Local), "go".to_owned())
        .await
        .unwrap();
    there
        .store
        .writer()
        .post_crew_report(InboxRecipient::Assistant, session.id, "usage limit reached")
        .await
        .unwrap();
    let MoveView::Ready { preview } = there.forge.move_view(opened.id).await.unwrap() else {
        panic!("the opened task was not sent yet");
    };
    assert_eq!(
        preview.report.unwrap(),
        format!("Report from an earlier computer:\n{both}\n\nLater message:\nusage limit reached")
    );
}

#[tokio::test]
async fn forged_tasks_on_github_are_reported_and_do_not_hide_the_good_one() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let main = git(&fixture.repo, &argv!["rev-parse", "main"]);
    fixture.send(task.id).await;
    let huge = "x".repeat(1_100_000);
    let details = |head: &str, base: &str| {
        json!({
            "format": 1, "key": "XX-1", "title": "Forged", "brief": "", "report": null,
            "answers": [], "base": base, "fork": main, "head": head, "tree": "", "repo": "acme/demo",
            "files": [],
        })
        .to_string()
    };
    let forged: [Forged<'_>; 5] = [
        (&[("task.json", "nonsense")], &[&main], "damaged"),
        (
            &[("task.json", "{}"), ("run.sh", "x")],
            &[&main],
            "does not know",
        ),
        (&[("task.json", &huge)], &[&main], "too large"),
        (&[("other.json", "{}")], &[&main], "does not know"),
        (&[("task.json", "{}")], &[], "one commit"),
    ];
    for (files, parents, _) in forged {
        let commit = fixture.commit_files(files, parents);
        fixture.push_from_outside(TaskId::new(), &commit);
    }
    let far_away = fixture.commit_from_the_far_future(&details(&main, "main"), &main);
    fixture.push_from_outside(TaskId::new(), &far_away);
    let there = Computer::new(&fixture, "there").await;

    let waiting = there.waiting().await;

    assert_eq!(waiting.tasks.len(), 1);
    assert_eq!(waiting.tasks[0].id, task.id);
    assert_eq!(waiting.problems.len(), forged.len() + 1);
    assert!(
        waiting
            .problems
            .iter()
            .any(|problem| problem.message.contains("its time is not valid")),
        "{:?}",
        waiting.problems
    );
    for (_, _, reason) in forged {
        assert!(
            waiting
                .problems
                .iter()
                .any(|problem| problem.message.contains(reason)),
            "{reason}: {:?}",
            waiting.problems
        );
    }

    let unrelated = fixture.commit_files(&[("a.txt", "a")], &[]);
    for (head, base) in [
        (unrelated.as_str(), "main"),
        (main.as_str(), "--upload-pack=x"),
        (main.as_str(), "missing"),
    ] {
        let id = TaskId::new();
        let text = details(head, base);
        let commit = fixture.commit_files(&[("task.json", &text)], &[head]);
        fixture.push_from_outside(id, &commit);
        there.open(id).await.unwrap_err();
        assert_eq!(
            git(&fixture.remote, &argv!["rev-parse", Git::moved_ref(id)]),
            commit
        );
    }
    assert!(there.tasks().is_empty());
}

#[tokio::test]
async fn a_project_without_github_has_no_moved_tasks_and_an_unreachable_one_says_so() {
    let fixture = Fixture::new();
    fixture.task().await;
    git(
        &fixture.repo,
        &argv![
            "remote",
            "set-url",
            "origin",
            "https://example.test/acme/demo.git"
        ],
    );
    assert_eq!(
        fixture.forge.moved_tasks().await.unwrap(),
        MovedTasks::default()
    );
    git(&fixture.repo, &argv!["remote", "set-url", "origin", ORIGIN]);
    fs::rename(&fixture.remote, fixture.remote.with_extension("away")).unwrap();

    let waiting = fixture.forge.moved_tasks().await.unwrap();

    assert!(waiting.tasks.is_empty());
    assert_eq!(waiting.problems.len(), 1);
}

#[tokio::test]
async fn a_task_that_moves_takes_its_shared_card_and_its_joined_commit_away() {
    let fixture = Fixture::new();
    let (task, _worktree, head) = fixture.moving_task().await;
    let writer = fixture.store.writer();
    let other = writer
        .create_task(task.project_id, "stays here", "brief")
        .await
        .unwrap();
    let repo = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
    repo.keep_batch(&head).await.unwrap();
    let joined = |task_id| BatchTask {
        task_id,
        branch: Git::branch_name(task_id),
        head: head.clone(),
        left_out: None,
    };
    writer
        .open_merge_batch(
            NewMergeBatch {
                finish_mode: crewdeck_types::FinishMode::Land,
                change: CommitIntoTarget {
                    project_id: task.project_id,
                    base: "main".to_owned(),
                    base_head: head.clone(),
                    head: head.clone(),
                },
                tasks: vec![joined(other.id), joined(task.id)],
            },
            "changed",
        )
        .await
        .unwrap()
        .unwrap();
    let batches = || {
        git(
            &fixture.repo,
            &argv![
                "for-each-ref",
                "--format=%(refname)",
                "refs/crewdeck/batches"
            ],
        )
    };
    assert!(batches().contains(&head), "{}", batches());

    fixture.send(task.id).await;

    let open = fixture
        .store
        .reader()
        .unwrap()
        .open_merge_batches(task.project_id)
        .unwrap();
    assert_eq!(open, []);
    assert_eq!(batches(), "");
}

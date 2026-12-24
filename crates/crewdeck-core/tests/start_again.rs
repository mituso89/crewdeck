#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_store::{AttachmentFile, LocalMergeDetails, Store};
use crewdeck_types::{CardShape, ProjectId, TaskId, TaskState};

struct Fixture {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    project: ProjectId,
    task: TaskId,
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "user.name=crewdeck-test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
        git(&repo, &["checkout", "-q", "-b", "release"]);
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        let project = crewdeck_core::ensure_project(&store, &repo).await.unwrap();
        let task = store
            .writer()
            .create_task(project.id, "Fix it", "brief")
            .await
            .unwrap();
        Self {
            dir,
            store,
            project: project.id,
            task: task.id,
        }
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    async fn discard(&self) {
        let writer = self.store.writer();
        let worktrees = Git::new(self.repo(), self.dir.path().join("worktrees"));
        let worktree = worktrees.create_worktree(self.task, "main").await.unwrap();
        let head = worktrees.inspect(&worktree).await.unwrap().head;
        std::fs::write(worktree.path.join("notes.txt"), "unfinished\n").unwrap();
        let report = worktrees
            .discard(&worktree, DiscardUncommitted::Yes)
            .await
            .unwrap();
        writer
            .transition_task(self.task, TaskState::Running, None)
            .await
            .unwrap();
        let card = writer
            .emit_card(self.task, "Land it?", "", CardShape::Note)
            .await
            .unwrap();
        writer
            .record_local_discarded(
                self.task,
                card.id,
                LocalMergeDetails {
                    branch: worktree.branch,
                    base: "main".to_owned(),
                    head,
                },
                report.kept.reference,
                report.saved_head,
            )
            .await
            .unwrap();
        writer
            .transition_task(self.task, TaskState::Done, None)
            .await
            .unwrap();
    }

    async fn refusal(&self) -> String {
        let error = crewdeck_core::start_task_again(&self.store, self.dir.path(), self.task)
            .await
            .unwrap_err();
        assert!(
            self.store
                .reader()
                .unwrap()
                .task_record(self.task)
                .unwrap()
                .unwrap()
                .started_again_as
                .is_empty()
        );
        error.message
    }
}

#[tokio::test]
async fn a_discarded_task_starts_again_once() {
    let fixture = Fixture::new().await;
    fixture.discard().await;
    let (first, _) =
        crewdeck_core::start_task_again(&fixture.store, fixture.dir.path(), fixture.task)
            .await
            .unwrap();
    let (second, _) =
        crewdeck_core::start_task_again(&fixture.store, fixture.dir.path(), fixture.task)
            .await
            .unwrap();
    assert!(first.created);
    assert!(!second.created);
    assert_eq!(first.task.id, second.task.id);
}

#[tokio::test]
async fn a_task_without_saved_work_is_refused() {
    let fixture = Fixture::new().await;
    let message = fixture.refusal().await;
    assert!(message.contains("was not discarded"), "{message}");
}

#[tokio::test]
async fn missing_and_changed_saved_work_are_refused() {
    let fixture = Fixture::new().await;
    fixture.discard().await;
    let kept = format!("refs/crewdeck/kept/{}", fixture.task);
    git(&fixture.repo(), &["update-ref", &kept, "main"]);
    let message = fixture.refusal().await;
    assert!(message.contains("no longer what Discard kept"), "{message}");
    git(&fixture.repo(), &["update-ref", "-d", &kept]);
    let message = fixture.refusal().await;
    assert!(message.contains("is missing"), "{message}");
}

#[tokio::test]
async fn a_deleted_target_branch_is_refused() {
    let fixture = Fixture::new().await;
    fixture.discard().await;
    git(&fixture.repo(), &["branch", "-D", "main"]);
    let message = fixture.refusal().await;
    assert!(message.contains("main"), "{message}");
    assert!(message.contains("cannot start again"), "{message}");
}

#[tokio::test]
async fn a_removed_project_and_a_missing_folder_are_refused() {
    let fixture = Fixture::new().await;
    fixture.discard().await;
    std::fs::rename(fixture.repo(), fixture.dir.path().join("moved")).unwrap();
    let message = fixture.refusal().await;
    assert!(message.contains("cannot start again"), "{message}");
    fixture
        .store
        .writer()
        .remove_project(fixture.project)
        .await
        .unwrap();
    let message = fixture.refusal().await;
    assert!(message.contains("was removed from crewdeck"), "{message}");
}

#[tokio::test]
async fn a_task_started_again_keeps_the_files_of_the_first_one() {
    let mut fixture = Fixture::new().await;
    let writer = fixture.store.writer();
    let message = writer
        .post_user_message_with_files(
            fixture.project,
            "look".to_owned(),
            vec![AttachmentFile {
                name: "notes.md".to_owned(),
                content: b"notes".to_vec(),
            }],
        )
        .await
        .unwrap();
    let (task, _) = writer
        .create_task_from_message(fixture.project, "Fix it", "brief", message.id, None)
        .await
        .unwrap();
    fixture.task = task.id;
    fixture.discard().await;
    let (again, _) =
        crewdeck_core::start_task_again(&fixture.store, fixture.dir.path(), fixture.task)
            .await
            .unwrap();
    let reader = fixture.store.reader().unwrap();
    let files = reader.task_attachments(again.task.id).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files, reader.task_attachments(fixture.task).unwrap());
}

#[tokio::test]
async fn a_project_setting_that_names_a_task_folder_stops_a_new_start() {
    let fixture = Fixture::new().await;
    fixture.discard().await;
    let program = fixture.dir.path().join("worktrees").join("other/tool");
    let program = program.to_string_lossy().replace('\\', "/");
    git(&fixture.repo(), &["config", "core.sshCommand", &program]);

    let message = fixture.refusal().await;

    assert!(message.contains("core.sshcommand"), "{message}");
}

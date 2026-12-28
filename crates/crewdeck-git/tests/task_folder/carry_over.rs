use std::path::PathBuf;

use crewdeck_git::{DiscardUncommitted, Error, Git, HELD_REF_FOLDER, TaskWorktree};
use crewdeck_types::TaskId;

use crate::support::{Fixture, commit, git, git_output, head, read, write};

const STEPS: usize = 6;

struct EarlierTask {
    fixture: Fixture,
    worktree: TaskWorktree,
    shared: String,
    local: String,
    marker: String,
    head: String,
}

impl EarlierTask {
    async fn new() -> Self {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        write(&worktree.path, "work.txt", "work\n");
        let head = commit(&worktree.path, "work");
        let task = Self {
            shared: format!("refs/heads/{}", worktree.branch),
            local: format!("refs/heads/{}", worktree.local_branch()),
            marker: format!("refs/crewdeck/tasks/{}", worktree.task_id),
            fixture,
            worktree,
            head,
        };
        task.git(&[
            "branch",
            "-m",
            &task.worktree.local_branch(),
            &task.worktree.branch,
        ]);
        task.git(&["symbolic-ref", &task.marker, &task.shared]);
        task
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.fixture.repo, args)
    }

    fn take_steps(&self, count: usize) {
        let folder = self.worktree.path.to_string_lossy();
        let from = format!("branch.{}", self.worktree.branch);
        let to = format!("branch.{}", self.worktree.local_branch());
        let steps: [&[&str]; STEPS - 1] = [
            &["update-ref", &self.local, &self.head],
            &["-C", &folder, "symbolic-ref", "HEAD", &self.local],
            &["update-ref", "--no-deref", "-d", &self.shared, &self.head],
            &["symbolic-ref", &self.marker, &self.local],
            &["config", "--rename-section", &from, &to],
        ];
        for step in steps.iter().take(count) {
            self.git(step);
        }
    }

    fn exists(&self, reference: &str) -> bool {
        git_output(
            &self.fixture.repo,
            &["show-ref", "--verify", "--quiet", reference],
        )
        .status
        .success()
    }

    fn state(&self) -> String {
        let refs = self.git(&[
            "for-each-ref",
            "--format=%(refname) %(objectname) %(symref)",
        ]);
        let config = self.git(&["config", "--local", "--list"]);
        let checked_out = std::fs::read_to_string(self.records().join("HEAD")).unwrap();
        format!("{refs}\n{config}\n{checked_out}")
    }

    fn records(&self) -> PathBuf {
        git(&self.worktree.path, &["rev-parse", "--absolute-git-dir"]).into()
    }

    fn assert_carried(&self, case: &str) {
        assert!(!self.exists(&self.shared), "{case}");
        assert_eq!(self.git(&["rev-parse", &self.local]), self.head, "{case}");
        assert_eq!(self.git(&["symbolic-ref", &self.marker]), self.local);
        let checked_out = git(&self.worktree.path, &["symbolic-ref", "HEAD"]);
        assert_eq!(checked_out, self.local, "{case}");
        let config = self.git(&["config", "--local", "--list"]);
        assert!(!config.contains(&self.worktree.branch), "{case}: {config}");
    }

    async fn assert_refused(&self, case: &str) {
        let before = self.state();
        let opened = self.fixture.git.open_worktree(self.worktree.task_id).await;
        let discarded = self
            .fixture
            .git
            .discard_task(self.worktree.task_id, &self.head, DiscardUncommitted::Yes)
            .await;
        assert!(
            matches!(opened, Err(Error::NotOwned { .. })),
            "{case}: {opened:?}"
        );
        assert!(
            matches!(discarded, Err(Error::NotOwned { .. })),
            "{case}: {discarded:?}"
        );
        assert_eq!(self.state(), before, "{case}");
    }
}

#[tokio::test]
async fn an_earlier_task_goes_on_in_its_own_ref_folder_from_every_step() {
    for is_packed in [false, true] {
        for steps in 0..STEPS {
            let case = format!("packed: {is_packed}, steps: {steps}");
            let task = EarlierTask::new().await;
            write(&task.worktree.path, "draft.txt", "draft\n");
            task.take_steps(steps);
            if is_packed {
                task.git(&["pack-refs", "--all", "--prune"]);
            }

            let opened = task.fixture.git.open_worktree(task.worktree.task_id).await;

            assert_eq!(opened.unwrap(), task.worktree, "{case}");
            task.assert_carried(&case);
            assert_eq!(read(&task.worktree.path, "draft.txt"), "draft\n");
            let inspection = task.fixture.git.inspect(&task.worktree).await.unwrap();
            assert_eq!(inspection.ahead_of_base, 1, "{case}");
        }
    }
}

#[tokio::test]
async fn an_earlier_task_can_be_discarded_from_every_step() {
    for has_folder in [true, false] {
        for steps in 0..STEPS {
            let case = format!("folder: {has_folder}, steps: {steps}");
            let task = EarlierTask::new().await;
            let id = task.worktree.task_id;
            task.take_steps(steps);
            if !has_folder {
                let folder = task.worktree.path.to_string_lossy();
                task.git(&["worktree", "remove", "--force", &folder]);
            }

            let discarded = task
                .fixture
                .git
                .discard_task(id, &task.head, DiscardUncommitted::Yes)
                .await
                .unwrap();

            assert_eq!(discarded.base.as_deref(), Some("main"), "{case}");
            let kept = task.git(&["rev-parse", &Git::kept_ref(id)]);
            assert_eq!(kept, task.head, "{case}");
            assert!(!task.fixture.git.task_branch_exists(id).await.unwrap());
            let refs = task.git(&["for-each-ref"]);
            let left = format!("{refs}\n{}", task.git(&["config", "--local", "--list"]));
            assert!(!left.contains(&format!("tasks/{id}")), "{case}: {left}");
            assert!(!left.contains("crewdeck-base"), "{case}: {left}");
        }
    }
}

#[tokio::test]
async fn a_branch_that_is_not_clearly_the_tasks_own_stays_as_it_is() {
    for case in [
        "marker",
        "symbolic",
        "other branch",
        "detached",
        "two branches",
    ] {
        let task = EarlierTask::new().await;
        let folder = &task.worktree.path;
        match case {
            "marker" => {
                task.git(&["symbolic-ref", &task.marker, "refs/heads/main"]);
            }
            "symbolic" => {
                task.git(&["branch", "other", &task.head]);
                task.git(&["symbolic-ref", &task.shared, "refs/heads/other"]);
            }
            "other branch" => {
                git(folder, &["switch", "-q", "-c", "other"]);
            }
            "detached" => {
                git(folder, &["switch", "-q", "--detach"]);
            }
            _ => {
                let tree = format!("{}^{{tree}}", task.head);
                let foreign = git(folder, &["commit-tree", "-m", "foreign", &tree]);
                task.git(&["update-ref", &task.local, &foreign]);
            }
        }
        task.assert_refused(case).await;
    }
}

#[tokio::test]
async fn work_added_after_a_stopped_carry_over_is_kept() {
    let mut task = EarlierTask::new().await;
    task.take_steps(1);
    write(&task.worktree.path, "more.txt", "more\n");
    task.head = commit(&task.worktree.path, "more");

    let opened = task.fixture.git.open_worktree(task.worktree.task_id).await;

    opened.unwrap();
    task.assert_carried("newer work on the earlier branch");
}

#[tokio::test]
async fn a_task_on_top_of_another_task_finds_its_target_under_the_same_name() {
    for is_carried in [false, true] {
        let earlier = EarlierTask::new().await;
        let calls = &earlier.fixture.git;
        if is_carried {
            calls.open_worktree(earlier.worktree.task_id).await.unwrap();
        }
        let base = &earlier.worktree.branch;

        let next = calls.create_worktree(TaskId::new(), base).await.unwrap();

        assert_eq!(head(&next.path), earlier.head);
        calls.open_worktree(earlier.worktree.task_id).await.unwrap();
        let again = calls.open_worktree(next.task_id).await.unwrap();
        assert_eq!(&again.base, base);
        let inspection = calls.inspect(&again).await.unwrap();
        assert_eq!(inspection.base_head, earlier.head);
    }
}

#[tokio::test]
async fn the_local_name_of_a_target_works_in_a_task_folder() {
    for is_carried in [false, true] {
        let earlier = EarlierTask::new().await;
        let calls = &earlier.fixture.git;
        if is_carried {
            calls.open_worktree(earlier.worktree.task_id).await.unwrap();
        }
        let next = earlier.fixture.task().await;

        let target = calls.local_base(&earlier.worktree.branch).await.unwrap();

        git(&next.path, &["rebase", "-q", &target]);
        assert_eq!(head(&next.path), earlier.head);
        assert_eq!(calls.local_base("main").await.unwrap(), "main");
    }
}

#[tokio::test]
async fn a_target_given_by_its_local_name_is_recorded_by_its_shared_name() {
    let fixture = Fixture::new();
    let first = fixture.task().await;
    let given = format!("crewdeck/work/{}/task", first.task_id);
    let shared = format!("crewdeck/task/{}", first.task_id);

    let created = fixture
        .git
        .create_worktree(TaskId::new(), &given)
        .await
        .unwrap();
    let unstarted = fixture.task().await;
    let moved = fixture
        .git
        .move_unstarted_worktree(&unstarted, &given)
        .await
        .unwrap();

    for worktree in [created, moved] {
        assert_eq!(worktree.base, shared);
        let again = fixture.git.open_worktree(worktree.task_id).await.unwrap();
        assert_eq!(again.base, shared);
    }
}

#[tokio::test]
async fn a_task_that_targets_itself_by_its_local_name_is_not_pushed() {
    let fixture = Fixture::new();
    fixture.add_origin();
    let worktree = fixture.task().await;
    let itself = worktree.local_branch();
    let worktree = fixture
        .git
        .move_unstarted_worktree(&worktree, &itself)
        .await
        .unwrap();

    let refused = fixture
        .git
        .push_task_branch(&worktree, &head(&worktree.path))
        .await;

    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
}

#[tokio::test]
async fn cleaning_up_removes_the_ref_folder_of_the_task() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let refs = fixture.repo.join(".git/refs/heads/crewdeck/work");
    let folder = refs.join(worktree.task_id.to_string());
    std::fs::create_dir_all(folder.join(HELD_REF_FOLDER)).unwrap();
    git(&fixture.repo, &["pack-refs", "--all", "--prune"]);
    assert!(folder.join(HELD_REF_FOLDER).is_dir());

    let discarded = fixture.git.discard(&worktree, DiscardUncommitted::No).await;

    discarded.unwrap();
    assert!(!folder.exists());
}

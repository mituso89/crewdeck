#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{
    CopiedCommits, DiscardUncommitted, Error, Git, SecondCommitMade, SecondFix, SecondTarget,
    SecondWork, TaskWorktree, clone_repository,
};
use crewdeck_types::{SavedStart, TaskId};
use tempfile::TempDir;

struct TwoComputers {
    temp: TempDir,
    there: Git,
    here: Git,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn named(dir: &Path) {
    git(dir, &["config", "user.name", "Mona Tester"]);
    git(dir, &["config", "user.email", "mona@example.test"]);
    git(dir, &["config", "core.autocrlf", "false"]);
}

fn commit(dir: &Path, file: &str, content: &str) -> String {
    fs::write(dir.join(file), content).unwrap();
    git(dir, &["add", "--force", "--", file]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

impl TwoComputers {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let at = |name: &str| temp.path().join(name);
        fs::create_dir(at("seed")).unwrap();
        git(&at("seed"), &["init", "-q", "-b", "main"]);
        named(&at("seed"));
        commit(&at("seed"), "shared.txt", "one\n");
        git(&at("seed"), &["branch", "dev"]);
        git(
            temp.path(),
            &["clone", "-q", "--bare", "seed", "origin.git"],
        );
        let origin = at("origin.git").to_string_lossy().into_owned();
        let mut sides = Vec::new();
        for side in ["there", "here"] {
            let repo = clone_repository(&origin, &at(side)).await.unwrap();
            named(&repo);
            sides.push(Git::new(repo, at(&format!("{side}-tasks"))));
        }
        let here = sides.pop().unwrap();
        let there = sides.pop().unwrap();
        Self { temp, there, here }
    }

    fn bundle(&self) -> PathBuf {
        self.temp.path().join("work.bundle")
    }
}

#[tokio::test]
async fn the_commits_of_a_task_arrive_without_what_was_not_committed() {
    let both = TwoComputers::new().await;
    git(both.there.repo(), &["branch", "dev", "origin/dev"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "dev").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let before = both.there.work_marks(&BTreeMap::new()).await.unwrap();
    fs::write(worktree.path.join("work.txt"), "not committed\n").unwrap();
    fs::write(worktree.path.join(".env"), "KEY=secret-value\n").unwrap();
    assert_eq!(
        both.there.work_marks(&BTreeMap::new()).await.unwrap(),
        before
    );

    let copied = both.there.bundle_work(task_id, None, &both.bundle()).await;
    let CopiedCommits::Bundle { base, head: copied } = copied.unwrap() else {
        unreachable!("the work has commits");
    };
    assert_eq!((base.as_str(), &copied), ("dev", &head));
    let branches = git(both.here.repo(), &["for-each-ref", "refs/heads"]);

    let restored = both
        .here
        .restore_work(task_id, &base, &head, Some(&both.bundle()))
        .await
        .unwrap();
    let restored = restored.worktree.unwrap();
    let inspection = both.here.inspect(&restored).await.unwrap();
    assert_eq!((inspection.head, inspection.base), (head, base));
    assert_eq!(inspection.ahead_of_base, 1);
    assert!(inspection.dirty_files.is_empty());
    assert!(!restored.path.join(".env").exists());
    let text = fs::read_to_string(restored.path.join("work.txt")).unwrap();
    assert_eq!(text, "work\n");
    assert!(!branches.contains("crewdeck"));
    let left = git(both.here.repo(), &["for-each-ref", "refs/crewdeck/copied"]);
    assert_eq!(left, "");
    commit(&restored.path, "more.txt", "more\n");
    let marks = both.there.work_marks(&BTreeMap::new()).await.unwrap();
    assert_eq!(marks, before);
}

#[tokio::test]
async fn a_task_on_its_old_branch_name_has_the_same_mark_as_after_the_rename() {
    let both = TwoComputers::new().await;
    let repo = both.there.repo();
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let marks = both.there.work_marks(&BTreeMap::new()).await.unwrap();
    assert_eq!(marks.len(), 1);
    let before = format!("crewdeck/task/{task_id}");
    let now = format!("crewdeck/work/{task_id}/task");
    git(repo, &["branch", "-m", &now, &before]);
    let marker = format!("refs/crewdeck/tasks/{task_id}");
    let target = format!("refs/heads/{before}");
    git(repo, &["symbolic-ref", &marker, &target]);

    assert_eq!(
        both.there.work_marks(&BTreeMap::new()).await.unwrap(),
        marks
    );
    let copied = both.there.bundle_work(task_id, None, &both.bundle()).await;
    let CopiedCommits::Bundle { head: copied, .. } = copied.unwrap() else {
        unreachable!("the work has commits");
    };
    assert_eq!(copied, head);
    assert_eq!(
        both.there.work_marks(&BTreeMap::new()).await.unwrap(),
        marks
    );
}

#[tokio::test]
async fn work_that_holds_a_secret_file_is_not_copied() {
    let both = TwoComputers::new().await;
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    commit(&worktree.path, ".env", "KEY=secret-value\n");
    git(&worktree.path, &["rm", "-q", ".env"]);
    git(&worktree.path, &["commit", "-q", "-m", "remove it again"]);
    let copied = both.there.bundle_work(task_id, None, &both.bundle()).await;
    let expected = CopiedCommits::Secret {
        file: ".env".to_owned(),
    };
    assert_eq!(copied.unwrap(), expected);
    assert!(!both.bundle().exists());
}

#[tokio::test]
async fn a_task_without_own_commits_needs_no_bundle() {
    let both = TwoComputers::new().await;
    let task_id = TaskId::new();
    both.there.create_worktree(task_id, "main").await.unwrap();
    let copied = both.there.bundle_work(task_id, None, &both.bundle()).await;
    let CopiedCommits::None { base, head } = copied.unwrap() else {
        unreachable!("the work has no commits");
    };
    let restored = both.here.restore_work(task_id, &base, &head, None).await;
    assert!(
        restored
            .unwrap()
            .worktree
            .unwrap()
            .path
            .join("shared.txt")
            .exists()
    );
}

#[tokio::test]
async fn a_folder_without_the_start_of_the_work_is_refused() {
    let both = TwoComputers::new().await;
    commit(both.there.repo(), "newer.txt", "newer\n");
    git(both.there.repo(), &["push", "-q", "origin", "main"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let bundled = both.there.bundle_work(task_id, None, &both.bundle()).await;
    assert!(matches!(bundled.unwrap(), CopiedCommits::Bundle { .. }));
    let bundle = both.bundle();
    let restore = || {
        both.here
            .restore_work(task_id, "main", &head, Some(&bundle))
    };
    assert!(matches!(restore().await, Err(Error::CopiedWorkDoesNotFit)));
    git(both.here.repo(), &["fetch", "-q", "origin"]);
    assert!(restore().await.is_ok());
}

#[tokio::test]
async fn a_project_without_an_origin_copies_only_the_work_of_the_task() {
    let both = TwoComputers::new().await;
    git(both.there.repo(), &["remote", "remove", "origin"]);
    assert_eq!(both.there.origin_to_clone().await.unwrap(), None);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    commit(&worktree.path, "work.txt", "work\n");
    both.there
        .bundle_work(task_id, None, &both.bundle())
        .await
        .unwrap();
    let listed = git(
        both.here.repo(),
        &["bundle", "verify", &both.bundle().to_string_lossy()],
    );
    assert!(listed.contains("requires this ref"), "{listed}");
}

#[tokio::test]
async fn work_that_was_pushed_and_then_deleted_on_origin_is_still_in_the_copy() {
    let both = TwoComputers::new().await;
    let there = both.there.repo();
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let pushed = commit(&worktree.path, "pushed.txt", "pushed\n");
    let branch = format!("refs/heads/crewdeck/task/{task_id}");
    git(
        there,
        &["push", "-q", "origin", &format!("{pushed}:{branch}")],
    );
    both.there.fetch_for_copied_work().await.unwrap();
    let origin = both.temp.path().join("origin.git");
    git(&origin, &["update-ref", "-d", &branch]);

    for with_more in [false, true] {
        let head = if with_more {
            commit(&worktree.path, "more.txt", "more\n")
        } else {
            pushed.clone()
        };
        let bundle = both.bundle();
        let copied = both.there.bundle_work(task_id, None, &bundle).await;
        let expected = CopiedCommits::Bundle {
            base: "main".to_owned(),
            head: head.clone(),
        };
        assert_eq!(copied.unwrap(), expected);
        let clone = both.temp.path().join(&head);
        let clone = clone_repository(&origin.to_string_lossy(), &clone).await;
        let tasks = both.temp.path().join(format!("{head}-tasks"));
        let restored = Git::new(clone.unwrap(), tasks)
            .restore_work(task_id, "main", &head, Some(&bundle))
            .await;
        let path = restored.unwrap().worktree.unwrap().path;
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    }
}

#[tokio::test]
async fn work_on_a_branch_that_was_rewritten_on_origin_arrives_in_a_fresh_clone() {
    let both = TwoComputers::new().await;
    let there = both.there.repo();
    git(there, &["checkout", "-q", "-b", "dev", "origin/dev"]);
    let old = commit(there, "old.txt", "old\n");
    git(there, &["push", "-q", "origin", "dev"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "dev").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");

    let origin = both.temp.path().join("origin.git");
    git(&origin, &["update-ref", "refs/heads/dev", "main"]);
    git(&origin, &["gc", "-q", "--prune=now"]);
    both.there.fetch_for_copied_work().await.unwrap();
    assert_eq!(git(there, &["rev-parse", "refs/remotes/origin/dev"]), old);

    let bundle = both.bundle();
    let copied = both.there.bundle_work(task_id, None, &bundle).await;
    let expected = CopiedCommits::Bundle {
        base: "dev".to_owned(),
        head: head.clone(),
    };
    assert_eq!(copied.unwrap(), expected);
    let clone = both.temp.path().join("clone");
    let clone = clone_repository(&origin.to_string_lossy(), &clone).await;
    let clone = Git::new(clone.unwrap(), both.temp.path().join("clone-tasks"));
    let restored = clone.restore_work(task_id, "dev", &head, Some(&bundle));
    let path = restored.await.unwrap().worktree.unwrap().path;
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert!(path.join("old.txt").exists());
}

#[tokio::test]
async fn a_target_branch_that_is_rewritten_or_deleted_gives_resting_work_a_new_mark() {
    for deleted in [false, true] {
        let both = TwoComputers::new().await;
        let there = both.there.repo();
        git(there, &["checkout", "-q", "-b", "dev", "origin/dev"]);
        commit(there, "old.txt", "old\n");
        git(there, &["push", "-q", "origin", "dev"]);
        let task_id = TaskId::new();
        let worktree = both.there.create_worktree(task_id, "dev").await.unwrap();
        let head = commit(&worktree.path, "work.txt", "work\n");
        both.there.fetch_for_copied_work().await.unwrap();
        let mark = async || {
            let mut marks = both.there.work_marks(&BTreeMap::new()).await.unwrap();
            marks.remove(0)
        };
        let copied = mark().await;
        let bundle = both.bundle();
        let bundled = both.there.bundle_work(task_id, None, &bundle).await;
        assert!(matches!(bundled.unwrap(), CopiedCommits::Bundle { .. }));

        let other = both.temp.path().join("seed");
        let origin = both.temp.path().join("origin.git");
        git(&other, &["checkout", "-q", "main"]);
        commit(&other, "other.txt", "other\n");
        let to = origin.to_string_lossy().into_owned();
        git(&other, &["push", "-q", &to, "main"]);
        both.there.fetch_for_copied_work().await.unwrap();
        assert_eq!(mark().await, copied);

        if deleted {
            git(&origin, &["update-ref", "-d", "refs/heads/dev"]);
        } else {
            git(&origin, &["update-ref", "refs/heads/dev", "main"]);
        }
        git(&origin, &["gc", "-q", "--prune=now"]);
        both.there.fetch_for_copied_work().await.unwrap();
        let now = mark().await;
        assert_ne!(now, copied);
        assert!(now.names_the_same_commits(&copied.mark));

        let clone = both.temp.path().join("clone");
        let clone = clone_repository(&to, &clone).await.unwrap();
        let fits = Git::new(clone, both.temp.path().join("clone-tasks"));
        assert!(!fits.copied_work_fits(&head, Some(&bundle)).await.unwrap());
        let bundled = both.there.bundle_work(task_id, None, &bundle).await;
        assert!(matches!(bundled.unwrap(), CopiedCommits::Bundle { .. }));
        assert!(fits.copied_work_fits(&head, Some(&bundle)).await.unwrap());

        commit(&worktree.path, "more.txt", "more\n");
        assert!(!mark().await.names_the_same_commits(&copied.mark));
    }
}

#[tokio::test]
async fn commits_that_origin_has_are_not_copied_also_when_crewdeck_never_fetched() {
    let both = TwoComputers::new().await;
    let there = both.there.repo();
    let start = git(there, &["rev-parse", "origin/main"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let fetched = || git(there, &["for-each-ref", "refs/crewdeck/origin"]);
    let bundle = both.bundle();
    for has_fetched in [false, true] {
        if has_fetched {
            both.there.fetch_for_copied_work().await.unwrap();
        }
        assert_eq!(!fetched().is_empty(), has_fetched);
        let copied = both.there.bundle_work(task_id, None, &bundle).await;
        assert!(matches!(copied.unwrap(), CopiedCommits::Bundle { .. }));
        let listed = git(there, &["bundle", "verify", &bundle.to_string_lossy()]);
        let needed = listed.split("requires").nth(1).unwrap_or_default();
        assert!(needed.contains(&start), "{listed}");
    }
    let restored = both
        .here
        .restore_work(task_id, "main", &head, Some(&bundle));
    assert!(restored.await.is_ok());
}

#[tokio::test]
async fn work_fits_only_when_its_newest_commit_is_in_the_bundle_or_in_the_folder() {
    let both = TwoComputers::new().await;
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let start = git(&worktree.path, &["rev-parse", "HEAD"]);
    let head = commit(&worktree.path, "work.txt", "work\n");
    let prepare = ["commit-tree", "-p", &start, "-m", "prepared", "HEAD^{tree}"];
    git(&worktree.path, &["config", "user.name", "Mona Tester"]);
    let prepared = git(&worktree.path, &prepare);
    let second = format!("refs/crewdeck/second/{task_id}/own/{prepared}");
    git(both.there.repo(), &["update-ref", &second, &prepared]);
    let bundle = both.bundle();
    let push = |to: &str| {
        let refspec = format!("{head}:refs/heads/{to}");
        git(both.there.repo(), &["push", "-q", "origin", &refspec]);
    };
    let here = &both.here;

    push(&format!("crewdeck/task/{task_id}"));
    both.there
        .bundle_work(task_id, None, &bundle)
        .await
        .unwrap();
    assert!(here.copied_work_fits(&head, Some(&bundle)).await.unwrap());

    push("main");
    both.there
        .bundle_work(task_id, None, &bundle)
        .await
        .unwrap();
    assert!(!here.copied_work_fits(&head, Some(&bundle)).await.unwrap());
    here.fetch_for_copied_work().await.unwrap();
    assert!(here.copied_work_fits(&head, Some(&bundle)).await.unwrap());
    let restored = here.restore_work(task_id, "main", &head, Some(&bundle));
    restored.await.unwrap();
    assert_eq!(git(here.repo(), &["rev-parse", &second]), prepared);
}

struct Saved {
    both: TwoComputers,
    from: TaskId,
    next: TaskId,
    start: SavedStart,
}

impl Saved {
    async fn with_files(files: &[&str]) -> Self {
        let both = TwoComputers::new().await;
        let (from, next) = (TaskId::new(), TaskId::new());
        let worktree = both.there.create_worktree(from, "main").await.unwrap();
        for file in files {
            commit(&worktree.path, file, "saved\n");
        }
        let head = git(&worktree.path, &["rev-parse", "HEAD"]);
        let report = both.there.discard(&worktree, DiscardUncommitted::No);
        let start = SavedStart {
            from_task_id: from,
            base: "main".to_owned(),
            head,
            start: report.await.unwrap().saved_head,
        };
        Self {
            both,
            from,
            next,
            start,
        }
    }

    fn kept_ref(&self) -> String {
        format!("refs/crewdeck/kept/{}", self.from)
    }

    async fn marks(&self) -> Vec<String> {
        let saved = BTreeMap::from([(self.next, self.start.clone())]);
        let marks = self.both.there.work_marks(&saved).await.unwrap();
        assert!(marks.iter().all(|found| found.task_id == self.next));
        marks.into_iter().map(|found| found.mark).collect()
    }

    async fn bundle(&self) -> Result<CopiedCommits, Error> {
        let bundle = self.both.bundle();
        let there = &self.both.there;
        there
            .bundle_work(self.next, Some(&self.start), &bundle)
            .await
    }
}

#[tokio::test]
async fn a_task_can_start_from_its_saved_commits_on_the_other_computer() {
    let saved = Saved::with_files(&["saved.txt"]).await;
    let head = saved.start.start.clone();
    let expected = CopiedCommits::Bundle {
        base: "main".to_owned(),
        head: head.clone(),
    };
    assert_eq!(saved.bundle().await.unwrap(), expected);

    let here = &saved.both.here;
    let bundle = saved.both.bundle();
    let restore = || here.restore_saved(saved.next, saved.from, "main", &head, Some(&bundle));
    let before = refs_and_settings(here.repo());
    let restored = restore().await.unwrap();
    assert!(restored.worktree.is_none());
    here.undo_restore(&restored).await.unwrap();
    assert_eq!(refs_and_settings(here.repo()), before);

    restore().await.unwrap();
    let worktree = here.create_worktree_from_saved(saved.next, &saved.start);
    let path = worktree.await.unwrap().path;
    assert_eq!(
        fs::read_to_string(path.join("saved.txt")).unwrap(),
        "saved\n"
    );
}

#[tokio::test]
async fn saved_commits_are_joined_with_other_ones_that_are_kept_in_the_folder() {
    let saved = Saved::with_files(&["saved.txt"]).await;
    saved.bundle().await.unwrap();
    let here = &saved.both.here;
    let own = commit(here.repo(), "own.txt", "own\n");
    git(here.repo(), &["update-ref", &saved.kept_ref(), &own]);
    let before = refs_and_settings(here.repo());
    let (head, bundle) = (&saved.start.start, saved.both.bundle());
    let restore = || here.restore_saved(saved.next, saved.from, "main", head, Some(&bundle));
    let restored = restore().await.unwrap();
    here.undo_restore(&restored).await.unwrap();
    assert_eq!(refs_and_settings(here.repo()), before);

    restore().await.unwrap();
    for commit in [&own, head] {
        let kept = saved.kept_ref();
        git(here.repo(), &["merge-base", "--is-ancestor", commit, &kept]);
    }
    let worktree = here.create_worktree_from_saved(saved.next, &saved.start);
    let path = worktree.await.unwrap().path;
    assert_eq!(&git(&path, &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn saved_commits_have_a_mark_and_are_checked_for_secret_files() {
    let saved = Saved::with_files(&["saved.txt", ".env"]).await;
    let expected = CopiedCommits::Secret {
        file: ".env".to_owned(),
    };
    assert_eq!(saved.bundle().await.unwrap(), expected);

    let there = saved.both.there.repo();
    let first = saved.marks().await;
    assert_eq!(first.len(), 1);
    let newer = commit(there, "newer.txt", "newer\n");
    git(there, &["update-ref", &saved.kept_ref(), &newer]);
    let second = saved.marks().await;
    assert!(second.len() == 1 && second != first);
    let changed = saved.bundle().await;
    assert!(matches!(changed, Err(Error::SavedWorkChanged { .. })));
    git(there, &["update-ref", "-d", &saved.kept_ref()]);
    assert_eq!(saved.marks().await, Vec::<String>::new());
    let missing = saved.bundle().await;
    assert!(matches!(missing, Err(Error::SavedWorkMissing { .. })));
}

struct Stacked {
    both: TwoComputers,
    lower: TaskId,
    upper: TaskId,
    lower_path: PathBuf,
    upper_path: PathBuf,
}

impl Stacked {
    async fn without_an_origin() -> Self {
        let both = TwoComputers::new().await;
        for side in [&both.there, &both.here] {
            git(side.repo(), &["remote", "remove", "origin"]);
        }
        let (lower, upper) = (TaskId::new(), TaskId::new());
        let below = both.there.create_worktree(lower, "main").await.unwrap();
        commit(&below.path, "lower.txt", "lower\n");
        let base = Git::branch_name(lower);
        let above = both.there.create_worktree(upper, &base).await.unwrap();
        Self {
            both,
            lower,
            upper,
            lower_path: below.path,
            upper_path: above.path,
        }
    }

    async fn copy(&self, task_id: TaskId) -> (TaskId, String, String, PathBuf) {
        let bundle = self.both.temp.path().join(format!("{task_id}.bundle"));
        match self
            .both
            .there
            .bundle_work(task_id, None, &bundle)
            .await
            .unwrap()
        {
            CopiedCommits::Bundle { base, head } => (task_id, base, head, bundle),
            other => unreachable!("{other:?}"),
        }
    }

    async fn bring_here(&self, copies: [(TaskId, String, String, PathBuf); 2]) {
        let here = &self.both.here;
        for (_, _, head, bundle) in &copies {
            assert!(here.copied_work_fits(head, Some(bundle)).await.unwrap());
        }
        for (task_id, base, head, bundle) in &copies {
            let restored = here.restore_work(*task_id, base, head, Some(bundle)).await;
            let worktree = restored.unwrap().worktree.unwrap();
            assert_eq!(&git(&worktree.path, &["rev-parse", "HEAD"]), head);
        }
    }
}

#[tokio::test]
async fn without_an_origin_a_task_on_top_of_another_fits_where_only_the_target_branch_is() {
    let two = Stacked::without_an_origin().await;
    let only_the_start = two.copy(two.upper).await;
    let here = &two.both.here;
    let (_, _, head, bundle) = &only_the_start;
    assert!(here.copied_work_fits(head, Some(bundle)).await.unwrap());

    commit(&two.upper_path, "upper.txt", "upper\n");
    let copies = [two.copy(two.lower).await, two.copy(two.upper).await];
    two.bring_here(copies).await;
}

#[tokio::test]
async fn without_an_origin_a_task_fits_also_when_the_one_below_was_amended_later() {
    let two = Stacked::without_an_origin().await;
    commit(&two.upper_path, "upper.txt", "upper\n");
    let upper = two.copy(two.upper).await;
    let amend = ["commit", "-q", "--amend", "-m", "amended"];
    git(&two.lower_path, &amend);
    two.bring_here([two.copy(two.lower).await, upper]).await;
}

#[tokio::test]
async fn without_an_origin_a_secret_file_of_the_task_below_is_not_copied_either() {
    let two = Stacked::without_an_origin().await;
    commit(&two.lower_path, ".env", "KEY=secret-value\n");
    let below = git(&two.lower_path, &["rev-parse", "HEAD"]);
    git(&two.upper_path, &["reset", "-q", "--hard", &below]);
    commit(&two.upper_path, "upper.txt", "upper\n");
    let bundle = two.both.bundle();
    let copied = two.both.there.bundle_work(two.upper, None, &bundle).await;
    let expected = CopiedCommits::Secret {
        file: ".env".to_owned(),
    };
    assert_eq!(copied.unwrap(), expected);
    assert!(!bundle.exists());
}

#[tokio::test]
async fn recorded_bases_in_a_circle_or_missing_still_give_a_whole_copy() {
    let two = Stacked::without_an_origin().await;
    let repo = two.both.there.repo();
    let key = format!("branch.crewdeck/work/{}/task.crewdeck-base", two.lower);
    git(repo, &["config", &key, &Git::branch_name(two.upper)]);
    let circle = two.copy(two.upper).await;
    git(repo, &["config", "--unset", &key]);
    let missing = two.copy(two.upper).await;
    for (_, _, head, bundle) in [circle, missing] {
        let here = &two.both.here;
        assert!(here.copied_work_fits(&head, Some(&bundle)).await.unwrap());
    }
}

fn refs_and_settings(repo: &Path) -> (String, String) {
    (
        git(repo, &["for-each-ref"]),
        git(repo, &["config", "--local", "--list"]),
    )
}

#[tokio::test]
async fn restored_work_can_be_taken_back_and_brought_into_another_folder() {
    let both = TwoComputers::new().await;
    git(both.there.repo(), &["branch", "dev", "origin/dev"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "dev").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let prepared = format!("refs/crewdeck/second/{task_id}/main");
    git(both.there.repo(), &["update-ref", &prepared, &head]);
    let bundle = both.bundle();
    both.there
        .bundle_work(task_id, None, &bundle)
        .await
        .unwrap();

    let here = both.here.repo();
    let own = git(here, &["rev-parse", "HEAD"]);
    git(here, &["update-ref", &prepared, &own]);
    let before = refs_and_settings(here);
    let restored = both
        .here
        .restore_work(task_id, "dev", &head, Some(&bundle))
        .await
        .unwrap();
    assert_eq!(git(here, &["rev-parse", &prepared]), head);
    both.here.undo_restore(&restored).await.unwrap();
    assert_eq!(refs_and_settings(here), before);
    assert!(!restored.worktree.unwrap().path.exists());

    let origin = both.here.origin_to_clone().await.unwrap().unwrap();
    let other = both.temp.path().join("other");
    let other = clone_repository(&origin, &other).await.unwrap();
    let other = Git::new(other, both.here.worktrees());
    let restore = || other.restore_work(task_id, "dev", &head, Some(&bundle));
    let first = restore().await.unwrap();
    assert!(first.worktree.unwrap().path.join("work.txt").exists());
    let again = restore().await.unwrap();
    other.undo_restore(&again).await.unwrap();
    assert!(again.worktree.unwrap().path.join("work.txt").exists());
}

fn for_dev(task_id: TaskId, head: &str) -> SecondTarget<'_> {
    SecondTarget {
        task_id,
        first: "main",
        second: "dev",
        head,
        delivered: None,
        on_own_branch: false,
        refused: None,
        message: "For dev",
    }
}

fn solve(worktree: &TaskWorktree, fix: &SecondFix) -> String {
    let dir = &worktree.path;
    git(
        dir,
        &["switch", "-q", "--no-track", "-c", &fix.branch, &fix.target],
    );
    let picked = Command::new("git")
        .current_dir(dir)
        .args(["cherry-pick", &fix.own_change])
        .output()
        .unwrap();
    assert!(!picked.status.success());
    let solved = commit(dir, "shared.txt", "of both\n");
    git(dir, &["switch", "-q", &fix.task_branch]);
    solved
}

async fn with_a_solved_conflict(both: &TwoComputers) -> (TaskId, String, SecondFix, String) {
    let there = both.there.repo();
    git(there, &["switch", "-q", "--detach", "origin/dev"]);
    commit(there, "shared.txt", "of dev\n");
    git(there, &["push", "-q", "origin", "HEAD:refs/heads/dev"]);
    git(there, &["switch", "-q", "main"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let head = commit(&worktree.path, "shared.txt", "of the task\n");
    let found = both.there.second_work(&for_dev(task_id, &head)).await;
    let SecondWork::Conflict(fix) = found.unwrap() else {
        unreachable!("both changed the same line");
    };
    let solved = solve(&worktree, &fix);
    both.there
        .bundle_work(task_id, None, &both.bundle())
        .await
        .unwrap();
    both.here.fetch_for_copied_work().await.unwrap();
    (task_id, head, fix, solved)
}

#[tokio::test]
async fn a_conflict_that_was_solved_for_the_second_target_is_still_solved_after_the_restore() {
    let both = TwoComputers::new().await;
    let (task_id, head, _, solved) = with_a_solved_conflict(&both).await;
    both.here
        .restore_work(task_id, "main", &head, Some(&both.bundle()))
        .await
        .unwrap();
    let found = both.here.second_work(&for_dev(task_id, &head)).await;
    let SecondWork::Ready(ready) = found.unwrap() else {
        unreachable!("the conflict was solved on the other computer");
    };
    assert_eq!(
        (ready.head, ready.made),
        (solved, SecondCommitMade::ByCrewmate)
    );
}

#[tokio::test]
async fn taking_back_a_restore_leaves_the_solved_branches_of_the_folder_as_they_were() {
    let both = TwoComputers::new().await;
    let (task_id, head, fix, solved) = with_a_solved_conflict(&both).await;
    let here = both.here.repo();
    for has_its_own in [false, true] {
        if has_its_own {
            git(here, &["branch", &fix.branch]);
        }
        let before = refs_and_settings(here);
        let restored = both
            .here
            .restore_work(task_id, "main", &head, Some(&both.bundle()))
            .await
            .unwrap();
        assert_eq!(git(here, &["rev-parse", &fix.branch]), solved);
        both.here.undo_restore(&restored).await.unwrap();
        assert_eq!(refs_and_settings(here), before);

        let failed = both
            .here
            .restore_work(task_id, "gone", &head, Some(&both.bundle()))
            .await;
        assert!(matches!(failed, Err(Error::BaseNotFound(_))));
        assert_eq!(refs_and_settings(here), before);
    }
}

#[tokio::test]
async fn work_that_cannot_be_restored_leaves_nothing_behind() {
    let both = TwoComputers::new().await;
    git(both.there.repo(), &["branch", "dev", "origin/dev"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "dev").await.unwrap();
    let head = commit(&worktree.path, "work.txt", "work\n");
    let bundle = both.bundle();
    both.there
        .bundle_work(task_id, None, &bundle)
        .await
        .unwrap();

    let here = both.here.repo();
    let in_the_way = Git::local_branch_name(task_id);
    git(here, &["branch", &in_the_way]);
    for (base, missing) in [("dev", false), ("gone", true)] {
        let before = refs_and_settings(here);
        let fits = both.here.copied_base_fits(base).await;
        assert_eq!(matches!(fits, Err(Error::BaseNotFound(_))), missing);
        let restored = both
            .here
            .restore_work(task_id, base, &head, Some(&bundle))
            .await;
        assert!(restored.is_err());
        assert_eq!(refs_and_settings(here), before, "{base}");
        assert!(!both.here.worktrees().join(task_id.to_string()).exists());
    }
}

#[tokio::test]
async fn a_task_in_the_middle_of_a_rebase_is_copied_as_its_branch_is() {
    let both = TwoComputers::new().await;
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "main").await.unwrap();
    let head = commit(&worktree.path, "shared.txt", "of the task\n");
    commit(both.there.repo(), "shared.txt", "of main\n");
    let rebase = Command::new("git")
        .current_dir(&worktree.path)
        .args(["rebase", "main"])
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    assert!(both.there.open_worktree(task_id).await.is_err());

    let copied = both.there.bundle_work(task_id, None, &both.bundle()).await;
    let expected = CopiedCommits::Bundle {
        base: "main".to_owned(),
        head: head.clone(),
    };
    assert_eq!(copied.unwrap(), expected);
    let restored = both
        .here
        .restore_work(task_id, "main", &head, Some(&both.bundle()))
        .await
        .unwrap();
    let text = fs::read_to_string(restored.worktree.unwrap().path.join("shared.txt")).unwrap();
    assert_eq!(text, "of the task\n");
}

#[tokio::test]
async fn a_target_branch_that_is_new_on_origin_is_made_and_an_own_one_is_never_moved() {
    let both = TwoComputers::new().await;
    let (there, here) = (both.there.repo(), both.here.repo());
    git(there, &["switch", "-q", "-c", "release/2"]);
    let start = commit(there, "release.txt", "two\n");
    git(there, &["push", "-q", "origin", "release/2"]);
    let task_id = TaskId::new();
    let worktree = both.there.create_worktree(task_id, "release/2").await;
    let head = commit(&worktree.unwrap().path, "work.txt", "work\n");
    let bundle = both.bundle();
    both.there
        .bundle_work(task_id, None, &bundle)
        .await
        .unwrap();

    let missing = both.here.copied_base_fits("release/2").await;
    assert!(matches!(missing, Err(Error::BaseNotFound(_))));
    both.here.fetch_for_copied_work().await.unwrap();
    both.here.copied_base_fits("release/2").await.unwrap();
    let restore = || {
        both.here
            .restore_work(task_id, "release/2", &head, Some(&bundle))
    };
    let restored = restore().await.unwrap();
    assert_eq!(git(here, &["rev-parse", "release/2"]), start);
    both.here.undo_restore(&restored).await.unwrap();

    let own = git(here, &["rev-parse", "main"]);
    git(here, &["branch", "release/2", "main"]);
    restore().await.unwrap();
    assert_eq!(git(here, &["rev-parse", "release/2"]), own);
}

#[tokio::test]
async fn a_clone_never_goes_into_a_folder_that_has_files() {
    let both = TwoComputers::new().await;
    let origin = both.here.origin_to_clone().await.unwrap().unwrap();
    let used = clone_repository(&origin, both.here.repo()).await;
    assert!(matches!(used, Err(Error::CloneFolderInUse(_))));
}

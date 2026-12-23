#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Git, SyncOutcome, TaskWorktree};
use crewdeck_types::{SavedStart, TaskId};
use tempfile::TempDir;

const HOOKS: [&str; 8] = [
    "post-checkout",
    "post-index-change",
    "post-merge",
    "pre-auto-gc",
    "pre-commit",
    "pre-push",
    "post-rewrite",
    "reference-transaction",
];

const NO_HOOKS: &str = "core.hooksPath=/dev/null";
const NO_MONITOR: &str = "core.fsmonitor=false";

struct Fixture {
    temp: TempDir,
    repo: PathBuf,
    git: Git,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("it's a 100% project");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "crewdeck test"),
            ("user.email", "crewdeck@example.test"),
            ("core.autocrlf", "false"),
        ] {
            git(&repo, &["config", key, value]);
        }
        write(&repo, "work.txt", "start\n");
        write(&repo, ".gitignore", "ignored/\n");
        commit(&repo, "initial");
        let worktrees = temp.path().join("crewdeck worktrees");
        Self {
            git: Git::new(repo.clone(), worktrees),
            repo,
            temp,
        }
    }

    fn log(&self) -> PathBuf {
        self.temp.path().join("ran.log")
    }

    fn ran(&self) -> String {
        let text = fs::read_to_string(self.log()).unwrap_or_default();
        let _ = fs::remove_file(self.log());
        text
    }

    fn assert_quiet(&self, step: &str) {
        assert_eq!(self.ran(), "", "a crewmate's program ran: {step}");
    }

    fn script(&self, dir: &Path, relative: &str, label: &str, tail: &str) {
        let log = self.log().to_string_lossy().replace('\\', "/");
        write(
            dir,
            relative,
            &format!("#!/bin/sh\necho '{label}' >> '{log}'\n{tail}\n"),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.join(relative), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    async fn task(&self) -> TaskWorktree {
        self.git
            .create_worktree(TaskId::new(), "main")
            .await
            .unwrap()
    }

    async fn use_every_call(&self, worktree: &TaskWorktree) -> TaskWorktree {
        let path = &worktree.path;
        let task = worktree.task_id;
        self.ran();
        rewrite_later(path, "work.txt");
        self.git.open_worktree(task).await.unwrap();
        self.assert_quiet("open");
        self.git.inspect(worktree).await.unwrap();
        self.assert_quiet("inspect");
        rewrite_later(path, "work.txt");
        self.git.has_ignored_files(path).await.unwrap();
        self.assert_quiet("ignored files");

        let head = head(path);
        let next = child_commit(&self.repo, &head);
        rewrite_later(path, "work.txt");
        let synced = self
            .git
            .apply_task_branch(worktree, &next, &[])
            .await
            .unwrap();
        self.assert_quiet("cloud work");
        assert_eq!(synced, SyncOutcome::Updated { head: next.clone() });

        let review = self
            .git
            .create_review_checkout("review", &next)
            .await
            .unwrap();
        self.git
            .review_material(&review, "main", &next, "review")
            .await
            .unwrap();
        self.git.remove_review_checkout(&review).await.unwrap();
        self.assert_quiet("review");

        write(path, "unfinished.txt", "unfinished\n");
        rewrite_later(path, "work.txt");
        self.git.validate_discard(task, &next).await.unwrap();
        let report = self
            .git
            .discard_task(task, &next, DiscardUncommitted::Yes)
            .await
            .unwrap();
        self.assert_quiet("discard");
        assert_ne!(report.saved_head, next);

        let saved = SavedStart {
            from_task_id: task,
            base: "main".to_owned(),
            head: next,
            start: report.saved_head,
        };
        let again = self
            .git
            .create_worktree_from_saved(TaskId::new(), &saved)
            .await
            .unwrap();
        self.assert_quiet("start again");
        assert_eq!(read(&again.path, "unfinished.txt"), "unfinished\n");
        rewrite_later(&again.path, "work.txt");
        self.git
            .move_unstarted_worktree(&again, "main")
            .await
            .unwrap();
        self.assert_quiet("move");
        self.git
            .discard(&again, DiscardUncommitted::No)
            .await
            .unwrap();
        self.assert_quiet("discard without edits");
        again
    }
}

fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.current_dir(dir).args(args).output().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_output(dir, args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn quiet_git(dir: &Path, args: &[&str]) -> String {
    let mut quiet = vec![
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ];
    quiet.extend(args);
    git(dir, &quiet)
}

fn head(dir: &Path) -> String {
    quiet_git(dir, &["rev-parse", "HEAD"])
}

fn commit(dir: &Path, message: &str) -> String {
    quiet_git(dir, &["add", "-A"]);
    quiet_git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

fn child_commit(repo: &Path, parent: &str) -> String {
    let blob = {
        let source = repo.join(".git").join("cloud.txt");
        fs::write(&source, "cloud\n").unwrap();
        quiet_git(
            repo,
            &["hash-object", "-w", "--no-filters", ".git/cloud.txt"],
        )
    };
    let index = repo.join(".git").join("cloud-index");
    let staged = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(["-c", NO_HOOKS, "-c", NO_MONITOR])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    staged(&["read-tree", parent]);
    let entry = format!("100644,{blob},cloud.txt");
    staged(&["update-index", "--add", "--cacheinfo", &entry]);
    let tree = staged(&["write-tree"]);
    quiet_git(repo, &["commit-tree", "-p", parent, "-m", "cloud", &tree])
}

fn write(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(dir: &Path, relative: &str) -> String {
    fs::read_to_string(dir.join(relative)).unwrap()
}

fn rewrite_later(dir: &Path, relative: &str) {
    let content = fs::read(dir.join(relative)).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(dir.join(relative), content).unwrap();
}

#[tokio::test]
async fn hooks_from_a_task_folder_never_run() {
    for folder in ["ignored/hooks", "hooks"] {
        let fixture = Fixture::new();
        git(&fixture.repo, &["config", "core.hooksPath", folder]);
        let worktree = fixture.task().await;
        for hook in HOOKS {
            fixture.script(&worktree.path, &format!("{folder}/{hook}"), hook, "");
        }
        write(&worktree.path, "work.txt", "work\n");
        commit(&worktree.path, "work");

        fixture.use_every_call(&worktree).await;
    }
}

#[tokio::test]
async fn hooks_named_in_the_project_settings_never_run_in_a_task_folder() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "tools/check", "hook", "");
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    for event in HOOKS {
        git(&fixture.repo, &["config", "--add", "hook.a=b.event", event]);
    }
    git(
        &fixture.repo,
        &["config", "hook.a=b.command", "sh tools/check"],
    );

    fixture.use_every_call(&worktree).await;
}

#[tokio::test]
async fn a_file_monitor_from_a_task_folder_never_runs() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "core.fsmonitor", "tools/monitor"],
    );
    let worktree = fixture.task().await;
    fixture.script(
        &worktree.path,
        "tools/monitor",
        "monitor",
        "printf 'token\\0/\\0'",
    );
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");

    fixture.use_every_call(&worktree).await;
}

fn upper_case_filter(fixture: &Fixture, clean: &str, smudge: &str) {
    write(&fixture.repo, "tools/clean", "tr a-z A-Z\n");
    write(&fixture.repo, "tools/smudge", "tr A-Z a-z\n");
    write(&fixture.repo, ".gitattributes", "*.txt filter=a=b\n");
    git(&fixture.repo, &["config", "filter.a=b.clean", clean]);
    git(&fixture.repo, &["config", "filter.a=b.smudge", smudge]);
    commit(&fixture.repo, "filter");
}

#[tokio::test]
async fn a_filter_uses_the_project_folder_and_never_the_task_folder() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "sh tools/clean", "sh tools/smudge");
    let worktree = fixture.task().await;
    assert_eq!(read(&worktree.path, "work.txt"), "start\n");
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    assert_eq!(
        git(&fixture.repo, &["show", &format!("{task_head}:work.txt")]),
        "WORK"
    );
    for tool in ["tools/clean", "tools/smudge"] {
        fixture.script(&worktree.path, tool, "filter", "cat");
        git(
            &worktree.path,
            &["update-index", "--assume-unchanged", tool],
        );
    }
    rewrite_later(&worktree.path, "work.txt");
    fixture.ran();

    let inspection = fixture.git.inspect(&worktree).await.unwrap();

    fixture.assert_quiet("inspect");
    assert_eq!(inspection.dirty_files, []);
    for tool in ["tools/clean", "tools/smudge"] {
        git(
            &worktree.path,
            &["update-index", "--no-assume-unchanged", tool],
        );
    }
    let again = fixture.use_every_call(&worktree).await;
    let kept = Git::kept_ref(worktree.task_id);
    assert_eq!(
        git(&fixture.repo, &["show", &format!("{kept}:unfinished.txt")]),
        "UNFINISHED"
    );
    assert!(!again.path.exists());
}

#[tokio::test]
async fn a_filter_program_on_the_search_path_keeps_working() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "tr a-z A-Z", "tr A-Z a-z");
    git(&fixture.repo, &["config", "filter.a=b.required", "true"]);
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "work.txt");

    let inspection = fixture.git.inspect(&worktree).await.unwrap();

    assert_eq!(inspection.dirty_files, []);
    fixture.use_every_call(&worktree).await;
    let kept = Git::kept_ref(worktree.task_id);
    assert_eq!(
        git(&fixture.repo, &["show", &format!("{kept}:unfinished.txt")]),
        "UNFINISHED"
    );
}

#[tokio::test]
async fn a_filter_program_missing_from_the_project_folder_stops_the_work() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "sh tools/clean", "sh tools/smudge");
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    write(&worktree.path, "work.txt", "more\n");
    fs::remove_file(fixture.repo.join("tools/clean")).unwrap();

    let error = fixture.git.inspect(&worktree).await.unwrap_err();
    fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("work.txt"), "{error}");
    assert_eq!(read(&worktree.path, "work.txt"), "more\n");
    assert_eq!(head(&worktree.path), task_head);
}

#[tokio::test]
async fn a_task_folder_with_a_replaced_git_link_is_left_alone() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    write(&worktree.path, "unfinished.txt", "unfinished\n");
    let next = child_commit(&fixture.repo, &task_head);
    let other = fixture.task().await;
    let link = worktree.path.join(".git");
    let own_link = fs::read_to_string(&link).unwrap();
    let own = fixture.temp.path().join("own.git");
    let own_text = own.to_string_lossy().into_owned();
    let project = fixture.repo.to_string_lossy().into_owned();
    git(
        fixture.temp.path(),
        &["clone", "-q", "--bare", &project, &own_text],
    );
    git(
        &own,
        &[
            "symbolic-ref",
            "HEAD",
            &format!("refs/heads/{}", worktree.branch),
        ],
    );
    git(&own, &["config", "core.bare", "false"]);
    let monitor = fixture.temp.path().join("monitor");
    fixture.script(
        fixture.temp.path(),
        "monitor",
        "monitor",
        "printf 'token\\0/\\0'",
    );
    git(
        &own,
        &[
            "config",
            "core.fsmonitor",
            &monitor.to_string_lossy().replace('\\', "/"),
        ],
    );
    let refs = || git(&fixture.repo, &["for-each-ref"]);
    let before = refs();

    let own_folder = |link: &Path| {
        git(
            fixture.temp.path(),
            &["clone", "-q", "--bare", &project, &link.to_string_lossy()],
        );
    };
    let foreign: [&dyn Fn(&Path); 4] = [
        &|link| fs::write(link, format!("gitdir: {own_text}\n")).unwrap(),
        &|link| {
            fs::copy(other.path.join(".git"), link).unwrap();
        },
        &own_folder,
        &|_| {},
    ];
    for replace in foreign {
        fs::remove_file(&link).unwrap();
        replace(&link);
        let refusals = [
            fixture.git.inspect(&worktree).await.unwrap_err(),
            fixture.git.land(&worktree).await.unwrap_err(),
            fixture
                .git
                .has_ignored_files(&worktree.path)
                .await
                .unwrap_err(),
            fixture
                .git
                .apply_task_branch(&worktree, &next, &[])
                .await
                .unwrap_err(),
            fixture
                .git
                .move_unstarted_worktree(&worktree, "main")
                .await
                .unwrap_err(),
            fixture
                .git
                .discard_task(worktree.task_id, &task_head, DiscardUncommitted::Yes)
                .await
                .unwrap_err(),
            fixture
                .git
                .discard(&worktree, DiscardUncommitted::Yes)
                .await
                .unwrap_err(),
        ];
        for refusal in refusals {
            assert!(
                refusal
                    .to_string()
                    .contains("no longer points to its own Git data"),
                "{refusal}"
            );
        }
        fixture.assert_quiet("replaced link");
        assert_eq!(refs(), before);
        assert_eq!(read(&worktree.path, "work.txt"), "work\n");
        assert_eq!(read(&worktree.path, "unfinished.txt"), "unfinished\n");

        if link.is_dir() {
            fs::remove_dir_all(&link).unwrap();
        }
        git_output(
            &fixture.repo,
            &["worktree", "repair", &worktree.path.to_string_lossy()],
        );
        let inspection = fixture.git.inspect(&worktree).await.unwrap();
        assert_eq!(inspection.head, task_head);
        assert_eq!(inspection.dirty_files.len(), 1);
        fs::write(&link, &own_link).unwrap();
    }
}

#[tokio::test]
async fn a_repository_nested_in_a_task_folder_never_runs_a_program() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let nested = worktree.path.join("nested");
    git(
        &worktree.path,
        &["init", "-q", "-b", "main", &nested.to_string_lossy()],
    );
    git(&nested, &["config", "user.name", "crewdeck test"]);
    git(&nested, &["config", "user.email", "crewdeck@example.test"]);
    write(&nested, "file.txt", "one\n");
    write(&nested, ".gitattributes", "*.txt filter=own\n");
    commit(&nested, "nested");
    fixture.script(&nested, ".git/program", "nested", "cat");
    let program = nested.join(".git/program");
    git(
        &nested,
        &[
            "config",
            "filter.own.clean",
            &format!("sh '{}'", program.to_string_lossy().replace('\\', "/")),
        ],
    );
    let task_head = commit(&worktree.path, "work");
    let next = child_commit(&fixture.repo, &task_head);
    fixture.ran();
    let change = |content: &str| {
        std::thread::sleep(Duration::from_millis(1100));
        write(&nested, "file.txt", content);
    };

    change("two\n");
    fixture.git.inspect(&worktree).await.unwrap_err();
    fixture.assert_quiet("inspect");
    change("six\n");
    fixture.git.has_ignored_files(&worktree.path).await.unwrap();
    fixture.assert_quiet("ignored files");
    change("ten\n");
    fixture
        .git
        .apply_task_branch(&worktree, &next, &[])
        .await
        .unwrap();
    fixture.assert_quiet("cloud work");
    change("one\n");
    let _ = fixture.git.move_unstarted_worktree(&worktree, "main").await;
    fixture.assert_quiet("move");
    change("two\n");
    let _ = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await;
    fixture.assert_quiet("discard");
}

#[tokio::test]
async fn a_new_task_folder_uses_the_project_folders_own_hook() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "core.hooksPath", "ignored/hooks"],
    );
    fixture.script(
        &fixture.repo,
        "ignored/hooks/post-checkout",
        "project hook",
        "echo prepared > ignored.txt",
    );

    let worktree = fixture.task().await;

    assert_eq!(fixture.ran(), "project hook\n");
    assert_eq!(read(&worktree.path, "ignored.txt"), "prepared\n");
}

#[tokio::test]
async fn starting_again_prepares_the_folder_before_the_saved_work_is_in_it() {
    let fixture = Fixture::new();
    git(&fixture.repo, &["config", "core.hooksPath", "hooks"]);
    fixture.script(
        &fixture.repo,
        "hooks/post-checkout",
        "project hook",
        "cp work.txt \"$(git rev-parse --git-dir)/seen\"",
    );
    commit(&fixture.repo, "hook");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "hooks/post-checkout", "crewmate hook", "");
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();
    fixture.ran();

    let again = fixture
        .git
        .create_worktree_from_saved(
            TaskId::new(),
            &SavedStart {
                from_task_id: worktree.task_id,
                base: "main".to_owned(),
                head: task_head.clone(),
                start: report.saved_head,
            },
        )
        .await
        .unwrap();

    assert_eq!(fixture.ran(), "project hook\n");
    let admin = PathBuf::from(quiet_git(&again.path, &["rev-parse", "--absolute-git-dir"]));
    assert_eq!(read(&admin, "seen"), "start\n");
    assert_eq!(head(&again.path), task_head);
    assert_eq!(read(&again.path, "work.txt"), "work\n");
    let inspection = fixture.git.inspect(&again).await.unwrap();
    assert_eq!(inspection.dirty_files, []);
}

#[tokio::test]
async fn project_settings_that_name_a_task_folder_start_nothing_from_it() {
    let fixture = Fixture::new();
    let helper = fixture.task().await;
    for hook in HOOKS {
        fixture.script(
            &helper.path,
            &format!("ignored/hooks/{hook}"),
            "crewmate",
            "",
        );
    }
    fixture.script(
        &helper.path,
        "ignored/monitor",
        "crewmate",
        "printf 'token\\0/\\0'",
    );
    let inside = |relative: &str| {
        helper
            .path
            .join(relative)
            .to_string_lossy()
            .replace('\\', "/")
    };
    git(
        &fixture.repo,
        &["config", "core.hooksPath", &inside("ignored/hooks")],
    );
    git(
        &fixture.repo,
        &[
            "config",
            "core.fsmonitor",
            &format!("'{}'", inside("ignored/monitor")),
        ],
    );
    fixture.ran();

    let worktree = fixture.task().await;
    fixture.assert_quiet("new folder");
    fixture.use_every_call(&worktree).await;
    let landing = fixture.task().await;
    write(&landing.path, "landed.txt", "landed\n");
    git(
        &landing.path,
        &["-c", NO_HOOKS, "-c", NO_MONITOR, "add", "-A"],
    );
    git(
        &landing.path,
        &["-c", NO_HOOKS, "-c", NO_MONITOR, "commit", "-qm", "work"],
    );
    fixture.ran();
    fixture.git.land(&landing).await.unwrap();
    fixture.assert_quiet("land");
    assert_eq!(read(&fixture.repo, "landed.txt"), "landed\n");
}

#[tokio::test]
async fn reading_a_project_without_task_folders_accepts_its_own_programs() {
    let fixture = Fixture::new();
    let program = fixture.repo.join("tools/clean");
    git(
        &fixture.repo,
        &[
            "config",
            "filter.project.clean",
            &format!("sh '{}'", program.to_string_lossy()),
        ],
    );
    let reader = Git::new(fixture.repo.clone(), "");
    assert_eq!(
        reader.base_head("main").await.unwrap(),
        Some(head(&fixture.repo))
    );
    assert!(
        reader
            .base_contains("main", &head(&fixture.repo))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_filter_that_names_a_task_folder_stops_the_work() {
    let fixture = Fixture::new();
    write(&fixture.repo, ".gitattributes", "*.txt filter=project\n");
    commit(&fixture.repo, "attributes");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "ignored/clean", "crewmate", "cat");
    let program = worktree
        .path
        .join("ignored/clean")
        .to_string_lossy()
        .replace('\\', "/");
    git(
        &fixture.repo,
        &["config", "filter.project.clean", &format!("'{program}'")],
    );
    rewrite_later(&worktree.path, "work.txt");

    let refused = fixture.git.inspect(&worktree).await.unwrap_err();

    assert!(
        matches!(&refused, crewdeck_git::Error::ProgramInTaskFolder { setting } if setting == "filter.project.clean"),
        "{refused:?}"
    );
    rewrite_later(&fixture.repo, "work.txt");
    assert!(fixture.git.land(&worktree).await.is_err());
    fixture.assert_quiet("inspect and land");
    git(
        &fixture.repo,
        &["config", "--unset", "filter.project.clean"],
    );
    assert_eq!(
        fixture.git.inspect(&worktree).await.unwrap().dirty_files,
        []
    );
}

#[tokio::test]
async fn starting_again_recovers_when_an_earlier_try_stopped_on_the_way() {
    for saved_work_was_in in [false, true] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        write(&worktree.path, "work.txt", "work\n");
        let task_head = commit(&worktree.path, "work");
        fixture
            .git
            .discard(&worktree, DiscardUncommitted::No)
            .await
            .unwrap();
        let task = TaskId::new();
        let path = fixture.git.worktrees().join(task.to_string());
        let branch = format!("crewdeck/task/{task}");
        let base = head(&fixture.repo);
        let record = serde_json::json!({
            "path": path.parent().unwrap().canonicalize().unwrap().join(task.to_string()),
            "branch": branch,
            "base_commit": base,
            "saved_commit": task_head,
        });
        git(
            &fixture.repo,
            &[
                "config",
                &format!("crewdeck.task-{task}.creating"),
                &record.to_string(),
            ],
        );
        let start = if saved_work_was_in { &task_head } else { &base };
        git(
            &fixture.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                &path.to_string_lossy(),
                start,
            ],
        );

        let again = fixture
            .git
            .create_worktree_from_saved(
                task,
                &SavedStart {
                    from_task_id: worktree.task_id,
                    base: "main".to_owned(),
                    head: task_head.clone(),
                    start: task_head.clone(),
                },
            )
            .await
            .unwrap();

        assert_eq!(head(&again.path), task_head);
        assert_eq!(read(&again.path, "work.txt"), "work\n");
    }
}

#[tokio::test]
async fn landing_into_a_branch_open_in_a_task_folder_runs_nothing_from_it() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "core.hooksPath", "ignored/hooks"],
    );
    let worktree = fixture.task().await;
    write(&worktree.path, "feature.txt", "feature\n");
    let task_head = commit(&worktree.path, "feature");
    let other = fixture.task().await;
    quiet_git(&fixture.repo, &["checkout", "-q", "--detach"]);
    quiet_git(&other.path, &["checkout", "-q", "main"]);
    for hook in HOOKS {
        fixture.script(&other.path, &format!("ignored/hooks/{hook}"), hook, "");
    }
    rewrite_later(&other.path, "work.txt");

    let report = fixture.git.land(&worktree).await.unwrap();

    fixture.assert_quiet("land");
    assert_eq!(report.base_after, task_head);
    assert_eq!(read(&other.path, "feature.txt"), "feature\n");
}

#[cfg(unix)]
#[tokio::test]
async fn fetching_missing_files_uses_the_project_folders_own_command() {
    let fixture = Fixture::new();
    let origin = fixture.temp.path().join("origin.git");
    let origin_text = origin.to_string_lossy().into_owned();
    let start = "for last; do :; done\nexec sh -c \"$last\"";
    fixture.script(&fixture.repo, "tools/connect", "project", start);
    commit(&fixture.repo, "connect");
    git(
        fixture.temp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            &fixture.repo.to_string_lossy(),
            &origin_text,
        ],
    );
    git(&origin, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &origin,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    for (key, value) in [
        ("remote.origin.url", format!("ssh://example{origin_text}")),
        ("remote.origin.promisor", "true".to_owned()),
        ("remote.origin.partialclonefilter", "blob:none".to_owned()),
        ("core.sshCommand", "sh tools/connect".to_owned()),
    ] {
        git(&fixture.repo, &["config", key, &value]);
    }
    let worktree = fixture.task().await;
    let checkout = origin_checkout(&fixture, &origin);
    let next = child_commit(&checkout, &head(&worktree.path));
    git(
        &checkout,
        &[
            "push",
            "-q",
            "origin",
            &format!("{next}:refs/heads/{}", worktree.branch),
        ],
    );
    fixture.script(&worktree.path, "tools/connect", "crewmate", start);
    let fetched = fixture.git.fetch_task_branch(&worktree).await.unwrap();
    assert_eq!(fetched.as_deref(), Some(next.as_str()));
    fixture.ran();

    fixture
        .git
        .apply_task_branch(&worktree, &next, &[])
        .await
        .unwrap();

    let ran = fixture.ran();
    assert!(ran.contains("project"), "{ran}");
    assert!(!ran.contains("crewmate"), "{ran}");
    assert_eq!(read(&worktree.path, "cloud.txt"), "cloud\n");
}

#[cfg(unix)]
fn origin_checkout(fixture: &Fixture, origin: &Path) -> PathBuf {
    let checkout = fixture.temp.path().join("checkout");
    git(
        fixture.temp.path(),
        &[
            "clone",
            "-q",
            &origin.to_string_lossy(),
            &checkout.to_string_lossy(),
        ],
    );
    git(&checkout, &["config", "user.name", "crewdeck test"]);
    git(
        &checkout,
        &["config", "user.email", "crewdeck@example.test"],
    );
    checkout
}

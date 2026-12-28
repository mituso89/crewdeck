use std::fs;
#[cfg(unix)]
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Error, Git, SyncOutcome, TaskWorktree};
use crewdeck_types::{SavedStart, TaskId};

use crate::support::*;

fn use_filter(fixture: &Fixture, command: &str) {
    write(&fixture.repo, ".gitattributes", "*.txt filter=f\n");
    commit(&fixture.repo, "rule");
    for key in ["clean", "smudge"] {
        let key = format!("filter.f.{key}");
        git(&fixture.repo, &["config", &key, command]);
    }
}

fn state(worktree: &TaskWorktree, names: &[&str]) -> (String, String, Vec<Option<String>>) {
    let contents = names
        .iter()
        .map(|name| fs::read_to_string(worktree.path.join(name)).ok())
        .collect();
    (
        head(&worktree.path),
        git(
            &worktree.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        ),
        contents,
    )
}

#[track_caller]
fn assert_refused<T: std::fmt::Debug>(step: &str, result: Result<T, Error>) -> String {
    let error = result.err();
    assert!(
        matches!(error, Some(Error::FilterNotRun { .. })),
        "{step}: {error:?}"
    );
    let message = error.map(|error| error.to_string()).unwrap_or_default();
    assert!(
        message.starts_with(
            "this project uses a Git filter crewdeck will not run; finish this task by hand"
        ),
        "{step}: {message}"
    );
    message
}

async fn every_step_is_refused(fixture: &Fixture, worktree: &TaskWorktree, case: &str) {
    const FILES: [&str; 4] = ["work.txt", "unfinished.txt", ".gitattributes", "cloud.txt"];
    let path = &worktree.path;
    let task = worktree.task_id;
    let task_head = head(path);
    let next = child_commit(&fixture.repo, &task_head);
    rewrite_later(path, "work.txt");
    fixture.ran();
    let before = state(worktree, &FILES);
    let project = head(&fixture.repo);
    let git = &fixture.git;

    let place = path.display().to_string();
    let id = task.to_string();
    let in_folder = |message: String| {
        assert!(
            message.contains(&place) && message.contains(&id),
            "{case}: {message}"
        );
    };
    in_folder(assert_refused(case, git.inspect(worktree).await));
    in_folder(assert_refused(case, git.land(worktree).await));
    in_folder(assert_refused(
        case,
        git.land_at(worktree, &task_head, &project).await,
    ));
    in_folder(assert_refused(
        case,
        git.validate_discard(task, &task_head).await,
    ));
    for uncommitted in [DiscardUncommitted::No, DiscardUncommitted::Yes] {
        in_folder(assert_refused(
            case,
            git.discard(worktree, uncommitted).await,
        ));
        in_folder(assert_refused(
            case,
            git.discard_task(task, &task_head, uncommitted).await,
        ));
    }
    if task_head != project {
        in_folder(assert_refused(
            case,
            git.move_unstarted_worktree(worktree, "main").await,
        ));
    }
    let cloud = assert_refused(case, git.apply_task_branch(worktree, &next, &[]).await);
    assert!(cloud.contains("only on origin"), "{case}: {cloud}");
    assert!(cloud.contains(&worktree.branch), "{case}: {cloud}");
    in_folder(cloud);
    fixture.assert_quiet(case);
    assert_eq!(state(worktree, &FILES), before, "{case}");
    assert_eq!(head(&fixture.repo), project, "{case}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_task_that_uses_a_filter_is_refused_and_starts_no_program() {
    let mut cases = tokio::task::JoinSet::new();
    for command in [
        "sh tools/clean",
        "sh tools/clean %f",
        "sh \"$(git rev-parse --show-toplevel)/tools/clean\" %f",
        "sh tools/indirect %f",
        "tr a-z A-Z",
        "git-lfs clean -- %f; sh tools/clean",
    ] {
        cases.spawn(async move {
            let fixture = Fixture::new();
            write(&fixture.repo, "tools/clean", "cat\n");
            write(
                &fixture.repo,
                "tools/indirect",
                ". \"$(dirname \"$0\")/clean\"\n",
            );
            use_filter(&fixture, command);
            let worktree = fixture.task().await;
            fixture.script(&worktree.path, "tools/clean", "task", "cat");
            write(&worktree.path, "work.txt", "work\n");
            commit(&worktree.path, "work");
            write(&worktree.path, "unfinished.txt", "unfinished\n");
            every_step_is_refused(&fixture, &worktree, command).await;
        });
    }
    while let Some(case) = cases.join_next().await {
        case.unwrap();
    }
}

#[tokio::test]
async fn a_long_running_filter_is_refused() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "tools/filter", "filter", "cat");
    git(
        &fixture.repo,
        &["config", "filter.f.process", "sh tools/filter"],
    );
    write(
        &fixture.repo,
        ".git/info/attributes",
        "unfinished.txt filter=f\n",
    );
    write(&worktree.path, "unfinished.txt", "unfinished\n");

    every_step_is_refused(&fixture, &worktree, "process").await;
}

#[tokio::test]
async fn a_filter_is_found_wherever_a_task_can_ask_for_it() {
    for case in [
        "attributes not committed",
        "attributes in a folder",
        "a macro",
        "attributes removed after the commit",
        "a new file only",
        "an unusual file name",
    ] {
        let fixture = Fixture::new();
        write(&fixture.repo, "tools/clean", "cat\n");
        commit(&fixture.repo, "tool");
        let worktree = fixture.task().await;
        let path = &worktree.path;
        let rule = "*.txt filter=f\n";
        match case {
            "attributes not committed" => write(path, ".gitattributes", rule),
            "attributes in a folder" => {
                write(path, "a/b/.gitattributes", rule);
                write(path, "a/b/c.txt", "c\n");
            }
            "a macro" => write(path, ".gitattributes", "[attr]own filter=f\nwork.txt own\n"),
            "attributes removed after the commit" => {
                write(path, ".gitattributes", rule);
                commit(path, "rule");
                write(path, ".gitattributes", "\n");
            }
            "a new file only" => {
                write(path, ".gitattributes", "new.bin filter=f\n");
                commit(path, "rule");
                write(path, "new.bin", "new\n");
            }
            _ => {
                write(path, ".gitattributes", "it* filter=f\n");
                write(path, "it's \u{e9}, 100%f.bin", "odd\n");
                commit(path, "rule");
            }
        }
        fixture.script(path, "tools/clean", "task", "cat");
        git(
            &fixture.repo,
            &["config", "filter.f.clean", "sh tools/clean"],
        );

        every_step_is_refused(&fixture, &worktree, case).await;
    }
}

#[tokio::test]
async fn a_filter_that_no_file_uses_changes_nothing() {
    let fixture = Fixture::new();
    for key in ["clean", "smudge", "process"] {
        let key = format!("filter.f.{key}");
        git(&fixture.repo, &["config", &key, "false"]);
    }
    git(&fixture.repo, &["config", "filter.empty.clean", ""]);
    write(
        &fixture.repo,
        ".gitattributes",
        "*.md filter=f\n*.txt filter=missing\n.gitignore filter=empty\nwork.txt -filter\n",
    );
    commit(&fixture.repo, "rules");
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");

    fixture.use_every_call(&worktree).await;

    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "again\n");
    let done = commit(&worktree.path, "again");
    fixture.git.land(&worktree).await.unwrap();
    assert_eq!(head(&fixture.repo), done);
}

#[tokio::test]
async fn cloud_work_that_brings_a_filter_rule_with_its_file_is_refused_before_any_change() {
    let fixture = Fixture::new();
    git(&fixture.repo, &["config", "filter.f.smudge", "cat"]);
    let worktree = fixture.task().await;
    let start = head(&worktree.path);
    let other = fixture.task().await;
    write(&other.path, ".gitattributes", "cloud.txt filter=f\n");
    write(&other.path, "cloud.txt", "cloud\n");
    let fetched = commit(&other.path, "rule and file");

    let applied = fixture
        .git
        .apply_task_branch(&worktree, &fetched, &[])
        .await;

    assert_refused("cloud work", applied);
    assert_eq!(head(&worktree.path), start);
    assert!(!worktree.path.join(".gitattributes").exists());
    assert_eq!(git(&worktree.path, &["status", "--porcelain"]), "");
    let unchanged = fixture.git.apply_task_branch(&worktree, &start, &[]).await;
    assert_eq!(unchanged.unwrap(), SyncOutcome::Unchanged);
}

#[tokio::test]
async fn landing_into_a_project_folder_whose_own_rules_need_a_filter_changes_nothing() {
    let fixture = Fixture::new();
    git(&fixture.repo, &["config", "filter.f.smudge", "cat"]);
    let worktree = fixture.task().await;
    write(&worktree.path, "a.txt", "a\n");
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    write(&fixture.repo, ".gitattributes", "work.txt filter=f\n");
    let before = head(&fixture.repo);

    let landed = fixture.git.land(&worktree).await;

    assert_refused("land", landed);
    assert_eq!(head(&fixture.repo), before);
    assert!(!fixture.repo.join("a.txt").exists());
    assert_eq!(read(&fixture.repo, "work.txt"), "start\n");
}

#[tokio::test]
async fn landing_starts_no_filter_when_the_task_removed_the_last_file_that_uses_it() {
    let fixture = Fixture::new();
    use_filter(&fixture, "cat");
    let worktree = fixture.task().await;
    git(&worktree.path, &["rm", "-q", "work.txt"]);
    write(&worktree.path, "other.md", "other\n");
    commit(&worktree.path, "remove");
    fixture.script(fixture.root(), "filter", "project filter", "cat");
    let filter = fixture.root().join("filter");
    let command = format!("sh '{}'", filter.to_string_lossy().replace('\\', "/"));
    git(&fixture.repo, &["config", "filter.f.clean", &command]);
    rewrite_later(&fixture.repo, "work.txt");
    let before = head(&fixture.repo);

    fixture.git.inspect(&worktree).await.unwrap();
    let message = assert_refused("land", fixture.git.land(&worktree).await);

    assert!(
        message.contains(&worktree.path.display().to_string()),
        "{message}"
    );
    fixture.assert_quiet("land");
    assert_eq!(head(&fixture.repo), before);
    assert!(!fixture.repo.join("other.md").exists());
}

#[tokio::test]
async fn starting_again_from_work_that_uses_a_filter_is_refused_before_any_change() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, ".gitattributes", "*.txt filter=f\n");
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();
    git(&fixture.repo, &["config", "filter.f.smudge", "cat"]);
    let saved = SavedStart {
        from_task_id: worktree.task_id,
        base: "main".to_owned(),
        head: task_head,
        start: report.saved_head,
    };
    let refs = git(&fixture.repo, &["for-each-ref"]);
    let task = TaskId::new();

    let again = fixture.git.create_worktree_from_saved(task, &saved).await;

    let message = assert_refused("start again", again);
    assert!(
        message.contains(&Git::kept_ref(worktree.task_id)),
        "{message}"
    );
    assert!(!message.contains("task folder"), "{message}");
    assert_eq!(git(&fixture.repo, &["for-each-ref"]), refs);
    assert!(!fixture.git.worktrees().join(task.to_string()).exists());
}

#[tokio::test]
async fn hidden_content_is_never_stored() {
    let fixture = Fixture::new();
    write(&fixture.repo, "tools/mask", "sed 's/key=.*/key=HIDDEN/'\n");
    use_filter(&fixture, "sh tools/mask");
    git(&fixture.repo, &["config", "filter.f.required", "true"]);
    let worktree = fixture.task().await;
    write(
        &worktree.path,
        "tools/mask",
        "# changed\nsed 's/key=.*/key=HIDDEN/'\n",
    );
    write(&worktree.path, "work.txt", "key=visible\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "work.txt");

    let discarded = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await;

    assert_refused("discard", discarded);
    let kept = Git::kept_ref(worktree.task_id);
    assert!(git(&fixture.repo, &["for-each-ref", &kept]).is_empty());
    let open = fixture.root().join("open.txt");
    fs::write(&open, "key=visible\n").unwrap();
    let open = git(
        &fixture.repo,
        &["hash-object", "--no-filters", &open.to_string_lossy()],
    );
    let stored = git_output(&fixture.repo, &["cat-file", "-e", &open]);
    assert!(!stored.status.success());
}

#[tokio::test]
async fn a_new_task_folder_uses_the_projects_filter_as_git_does() {
    for smudge in [
        "tr A-Z a-z",
        "sh tools/smudge",
        "if [ -e %f ]; then exit 1; else tr A-Z a-z; fi",
    ] {
        let fixture = Fixture::new();
        write(&fixture.repo, "tools/smudge", "tr A-Z a-z\n");
        write(&fixture.repo, "work.txt", "START\n");
        write(&fixture.repo, ".gitattributes", "work.txt filter=f\n");
        commit(&fixture.repo, "rule");
        git(&fixture.repo, &["config", "filter.f.smudge", smudge]);
        git(&fixture.repo, &["config", "filter.f.required", "true"]);

        let worktree = fixture.task().await;

        assert_eq!(read(&worktree.path, "work.txt"), "start\n", "{smudge}");
        assert_refused(smudge, fixture.git.inspect(&worktree).await);
    }
}

#[tokio::test]
async fn a_new_task_folder_from_another_tasks_branch_starts_no_filter() {
    let fixture = Fixture::new();
    write(&fixture.repo, "tools/clean", "cat\n");
    use_filter(&fixture, "sh tools/clean");
    let first = fixture.task().await;
    fixture.script(&first.path, "tools/clean", "task", "cat");
    commit(&first.path, "own filter");
    let id = first.task_id;
    let other_case = format!("Crewdeck/WORK/{id}/TASK");
    let known = git_output(&fixture.repo, &["rev-parse", "--verify", &other_case]);
    if !known.status.success() {
        git(
            &fixture.repo,
            &["branch", &other_case, &first.local_branch()],
        );
    }
    fixture.ran();

    for (branch, named) in [
        (&first.branch, &first.branch),
        (&first.local_branch(), &first.branch),
        (&other_case, &other_case),
    ] {
        let second = fixture.git.create_worktree(TaskId::new(), branch).await;

        let message = assert_refused(branch, second);
        assert!(message.contains(named.as_str()), "{message}");
        fixture.assert_quiet(branch);
    }
}

#[tokio::test]
async fn programs_in_the_tasks_own_git_settings_never_run() {
    for (key, value) in [
        ("filter.f.clean", "sh ignored/own"),
        ("filter.f.process", "sh ignored/own"),
        ("filter.f.clean", "git-lfs clean -- %f; sh ignored/own"),
        ("credential.helper", "!sh ignored/own"),
        ("core.sshCommand", "sh ignored/own"),
    ] {
        let fixture = Fixture::new();
        git(
            &fixture.repo,
            &["config", "extensions.worktreeConfig", "true"],
        );
        write(&fixture.repo, ".gitattributes", "work.txt filter=f\n");
        commit(&fixture.repo, "rule");
        fixture.script(&fixture.repo, "ignored/own", "own settings", "cat");
        let worktree = fixture.task().await;
        write(&worktree.path, "work.txt", "work\n");
        commit(&worktree.path, "work");
        git(&worktree.path, &["config", "--worktree", key, value]);

        if key.starts_with("filter.") {
            every_step_is_refused(&fixture, &worktree, value).await;
        } else {
            fixture.use_every_call(&worktree).await;
        }
    }
}

#[tokio::test]
async fn git_stops_at_a_file_whose_filter_is_switched_off() {
    let fixture = Fixture::new();
    write(&fixture.repo, "tools/clean", "cat\n");
    use_filter(&fixture, "sh tools/clean");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "tools/clean", "task", "cat");
    rewrite_later(&worktree.path, "work.txt");
    fixture.ran();

    let looked = fixture.git.has_ignored_files(&worktree.path).await;

    assert_refused("without the check before it", looked);
    fixture.assert_quiet("without the check before it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_filter_rule_that_appears_during_a_step_starts_nothing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);

    let fixture = Fixture::new();
    write(&fixture.repo, "tools/clean", "cat\n");
    commit(&fixture.repo, "tool");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "tools/clean", "task", "cat");
    commit(&worktree.path, "own tool");
    git(
        &fixture.repo,
        &["config", "filter.f.clean", "sh tools/clean"],
    );
    let path = worktree.path.clone();
    let swap = std::thread::spawn(move || {
        while !DONE.load(Ordering::Relaxed) {
            write(&path, ".gitattributes", "*.txt filter=f\n");
            write(&path, "work.txt", "one\n");
            fs::remove_file(path.join(".gitattributes")).unwrap();
            write(&path, "work.txt", "two\n");
        }
    });

    for _ in 0..40 {
        let _ = fixture.git.inspect(&worktree).await;
        let _ = fixture.git.has_ignored_files(&worktree.path).await;
    }

    DONE.store(true, Ordering::Relaxed);
    swap.join().unwrap();
    fixture.assert_quiet("swapped rule");
}

#[tokio::test]
async fn an_edit_of_the_same_length_is_kept() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "limit = 10\n");
    commit(&worktree.path, "work");
    write(&worktree.path, "work.txt", "limit = 99\n");

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();

    let kept = format!("{}:work.txt", report.saved_head);
    assert_eq!(git(&fixture.repo, &["show", &kept]), "limit = 99");
}

#[cfg(unix)]
#[tokio::test]
async fn git_lfs_stores_whole_files_whatever_the_project_has_under_the_same_name() {
    if !with_git_lfs(
        "filters::git_lfs_stores_whole_files_whatever_the_project_has_under_the_same_name",
    ) {
        return;
    }
    for with_process in [false, true] {
        for in_project in [Some(20), Some(0), Some(3000), None] {
            let fixture = Fixture::new();
            use_git_lfs(&fixture);
            if with_process {
                let process = ["config", "filter.lfs.process", "git-lfs filter-process"];
                git(&fixture.repo, &process);
            }
            write(&fixture.repo, ".gitattributes", "*.bin filter=lfs\n");
            if let Some(size) = in_project {
                write(&fixture.repo, "a.bin", &"s".repeat(size));
            }
            commit(&fixture.repo, "lfs");
            let worktree = fixture.task().await;
            write(&worktree.path, "a.bin", &"L".repeat(5000));
            commit(&worktree.path, "large");
            rewrite_later(&worktree.path, "a.bin");
            write(&fixture.repo, "b.bin", "");
            let row = format!("{with_process} {in_project:?}");

            let seen = fixture.git.inspect(&worktree).await.unwrap();
            assert_eq!(seen.dirty_files, [], "{row}");
            write(&worktree.path, "a.bin", &"N".repeat(6000));
            write(&worktree.path, "b.bin", &"B".repeat(7000));
            let report = fixture
                .git
                .discard_task(
                    worktree.task_id,
                    &head(&worktree.path),
                    DiscardUncommitted::Yes,
                )
                .await
                .unwrap();

            for (file, content) in [("a.bin", "4e".repeat(6000)), ("b.bin", "42".repeat(7000))] {
                let saved = format!("{}:{file}", report.saved_head);
                let saved = git(&fixture.repo, &["show", &saved]);
                assert!(saved == format!("pointer {content}"), "{row} {file}");
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn the_folder_git_lfs_starts_in_is_removed_when_a_call_is_ended() {
    if !with_git_lfs("filters::the_folder_git_lfs_starts_in_is_removed_when_a_call_is_ended") {
        return;
    }
    let fixture = Fixture::new();
    use_git_lfs(&fixture);
    write(&fixture.repo, ".gitattributes", "*.bin filter=lfs\n");
    write(&fixture.repo, "a.bin", "start\n");
    commit(&fixture.repo, "lfs");
    let worktree = fixture.task().await;
    write(&worktree.path, "a.bin", "waits\n");
    rewrite_later(&worktree.path, "a.bin");

    let look = tokio::time::timeout(Duration::from_secs(2), fixture.git.inspect(&worktree)).await;

    assert!(look.is_err(), "{look:?}");
    assert_eq!(lfs_folders(&std::env::temp_dir()), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn git_lfs_keeps_working() {
    if !with_git_lfs("filters::git_lfs_keeps_working") {
        return;
    }
    let fixture = Fixture::new();
    use_git_lfs(&fixture);
    write(&fixture.repo, ".gitattributes", "*.txt filter=lfs\n");
    write(&fixture.repo, "work.txt", "start\n");
    git(&fixture.repo, &["rm", "-q", "--cached", "work.txt"]);
    commit(&fixture.repo, "lfs");
    let worktree = fixture.task().await;
    assert_eq!(read(&worktree.path, "work.txt"), "start\n");
    write(&worktree.path, "work.txt", "limit = 10\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "work.txt");
    let seen = fixture.git.inspect(&worktree).await.unwrap();
    assert_eq!(seen.dirty_files, []);
    write(&worktree.path, "work.txt", "limit = 99\n");
    let seen = fixture.git.inspect(&worktree).await.unwrap();
    assert_eq!(seen.dirty_files.len(), 1);
    commit(&worktree.path, "more");

    fixture.use_every_call(&worktree).await;

    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "landed\n");
    commit(&worktree.path, "landed");
    fixture.git.land(&worktree).await.unwrap();
    assert_eq!(read(&fixture.repo, "work.txt"), "landed\n");
    let stored = git(&fixture.repo, &["show", "HEAD:work.txt"]);
    assert!(stored.starts_with("pointer "), "{stored}");
}

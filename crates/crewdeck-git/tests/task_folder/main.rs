#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

mod carry_over;
mod checkouts;
mod discards;
mod filters;
mod layouts;
mod merges;
#[cfg(unix)]
mod moment;
mod new_folders;
mod records;
mod remotes;
mod support;
#[cfg(unix)]
mod swaps;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Git, TaskWorktree};
use crewdeck_types::{SavedStart, TaskId};
use support::*;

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
    write(&fixture.repo, "tools/check", "exit 0\n");
    commit(&fixture.repo, "own hook");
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
    let own = fixture.root().join("own.git");
    let own_text = own.to_string_lossy().into_owned();
    let project = fixture.repo.to_string_lossy().into_owned();
    git(
        fixture.root(),
        &["clone", "-q", "--bare", &project, &own_text],
    );
    git(
        &own,
        &[
            "symbolic-ref",
            "HEAD",
            &format!("refs/heads/{}", worktree.local_branch()),
        ],
    );
    git(&own, &["config", "core.bare", "false"]);
    let monitor = fixture.root().join("monitor");
    fixture.script(
        fixture.root(),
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
            fixture.root(),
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
                .push_task_branch(&worktree, &task_head)
                .await
                .unwrap_err(),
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
        } else if link.exists() {
            fs::remove_file(&link).unwrap();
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

fn nested_repository(fixture: &Fixture, worktree: &TaskWorktree) -> PathBuf {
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
    nested
}

#[tokio::test]
async fn a_repository_nested_in_a_task_folder_never_runs_a_program() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let nested = nested_repository(&fixture, &worktree);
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
async fn a_confirmed_discard_saves_work_beside_a_nested_repository_and_runs_nothing() {
    for is_head in [true, false] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let nested = nested_repository(&fixture, &worktree);
        let start = head(&worktree.path);
        let mut earlier = commit(&worktree.path, "work");
        quiet_git(&worktree.path, &["rm", "-q", "--cached", "nested"]);
        if !is_head {
            quiet_git(&worktree.path, &["reset", "-q", "--soft", &start]);
            let tree = format!("{earlier}^{{tree}}");
            let message = "crewdeck: tracked changes and new non-ignored files kept at discard";
            earlier = quiet_git(
                &fixture.repo,
                &["commit-tree", "-p", &start, "-m", message, &tree],
            );
        }
        write(&worktree.path, ".gitignore", "nested/\n");
        let removing = format!("refs/crewdeck/removing/{}", worktree.task_id);
        quiet_git(&fixture.repo, &["update-ref", &removing, &earlier]);
        std::thread::sleep(Duration::from_millis(1100));
        write(&nested, "file.txt", "two\n");
        write(&worktree.path, "work.txt", "mine\n");
        fixture.ran();

        let report = fixture
            .git
            .discard(&worktree, DiscardUncommitted::Yes)
            .await;

        fixture.assert_quiet("discard");
        let saved = report.unwrap().saved_head;
        let file = format!("{saved}:work.txt");
        assert_eq!(quiet_git(&fixture.repo, &["show", &file]), "mine");
        let entries = quiet_git(&fixture.repo, &["ls-tree", "-r", &saved]);
        assert!(!entries.contains("160000"), "{entries}");
        assert!(!worktree.path.exists());
    }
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
async fn a_task_folder_is_recognised_in_different_written_forms() {
    let fixture = Fixture::with_task_folders_in("crewdeck~1 ~2 worktrees");
    let helper = fixture.task().await;
    for hook in HOOKS {
        fixture.script(&helper.path, &format!("ignored/{hook}"), "crewmate", "");
    }
    for form in written_forms(&fixture, &helper.path.join("ignored")) {
        git(&fixture.repo, &["config", "core.hooksPath", &form]);
        fixture.ran();
        let worktree = fixture.task().await;
        fixture.assert_quiet(&form);
        fixture.use_every_call(&worktree).await;
    }
    quiet_git(&fixture.repo, &["config", "--unset", "core.hooksPath"]);
    let forms = written_forms(&fixture, &helper.path.join("ignored/own"));
    for form in forms.iter().filter(|form| !form.starts_with(['%', ':'])) {
        for value in [form.clone(), format!("sh '{form}' %f")] {
            git(&fixture.repo, &["config", "core.sshCommand", &value]);
            let refused = fixture.git.create_worktree(TaskId::new(), "main").await;
            assert!(
                matches!(&refused, Err(crewdeck_git::Error::ProgramInTaskFolder { setting }) if setting == "core.sshcommand"),
                "{value}: {refused:?}"
            );
        }
        quiet_git(&fixture.repo, &["config", "--unset", "core.sshCommand"]);
        for value in [as_helper(form), format!("!sh '{form}'")] {
            quiet_git(&fixture.repo, &["config", "credential.helper", &value]);
            let refused = fixture.git.create_worktree(TaskId::new(), "main").await;
            assert!(
                matches!(&refused, Err(crewdeck_git::Error::ProgramInTaskFolder { setting }) if setting == "credential.helper"),
                "{value}: {refused:?}"
            );
        }
        quiet_git(&fixture.repo, &["config", "--unset", "credential.helper"]);
    }
}

#[tokio::test]
async fn ordinary_settings_with_a_home_folder_are_accepted() {
    let fixture = Fixture::with_task_folders_in("crewdeck~1 ~2 worktrees");
    for (key, value) in [
        ("core.sshCommand", "ssh -i ~/.ssh/own~1 -o Port=22"),
        ("core.askPass", "~/tools/ask"),
        ("credential.helper", "!~/tools/helper --file=~/.own~"),
        ("gpg.program", "~/tools/gpg"),
        ("gpg.ssh.program", "%(prefix)/bin/ssh-keygen"),
        ("diff.own.textconv", "~no-such-user/tools/text"),
        ("merge.own.driver", "~/../tools/merge %A %O %B"),
        ("commit.template", "~/.template"),
        ("url.https://example.test/~own/.insteadOf", "own:"),
    ] {
        quiet_git(&fixture.repo, &["config", key, value]);
    }
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    let done = commit(&worktree.path, "work");
    fixture.git.inspect(&worktree).await.unwrap();
    fixture.git.land(&worktree).await.unwrap();
    assert_eq!(head(&fixture.repo), done);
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
async fn a_new_task_folder_is_not_filled_by_another_task_folder() {
    let fixture = Fixture::new();
    write(&fixture.repo, ".gitattributes", "*.txt filter=project\n");
    fixture.script(&fixture.repo, "tools/smudge", "project", "cat");
    commit(&fixture.repo, "attributes");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "ignored/smudge", "crewmate", "cat");
    let from_root = worktree.path.strip_prefix(fixture.root()).unwrap();
    let from_root = from_root.to_string_lossy().replace('\\', "/");
    for from_new_folder in [
        format!("../{}", worktree.task_id),
        format!("../../{from_root}"),
        format!("tools/../../{}", worktree.task_id),
    ] {
        for key in ["filter.project.smudge", "filter.project.process"] {
            let command = format!("sh '{from_new_folder}/ignored/smudge'");
            git(&fixture.repo, &["config", key, &command]);

            let refused = fixture
                .git
                .create_worktree(TaskId::new(), "main")
                .await
                .unwrap_err();

            assert!(
                matches!(&refused, crewdeck_git::Error::ProgramInTaskFolder { setting } if setting == key),
                "{refused:?}"
            );
            fixture.assert_quiet(key);
            git(&fixture.repo, &["config", "--unset", key]);
        }
    }
    git(
        &fixture.repo,
        &["config", "filter.project.smudge", "sh tools/smudge"],
    );
    fixture.task().await;
    assert!(fixture.ran().contains("project"));
    git(
        &fixture.repo,
        &["config", "filter.project.smudge", "sh ../tools/smudge"],
    );
    fixture.task().await;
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
async fn a_new_folder_that_got_no_files_yet_is_made_again() {
    let fixture = Fixture::new();
    let earlier = fixture.task().await;
    write(&earlier.path, "one.txt", "one\n");
    let start = commit(&earlier.path, "one");
    let task = TaskId::new();
    let path = fixture.git.worktrees().join(task.to_string());
    let branch = format!("crewdeck/task/{task}");
    let record = serde_json::json!({
        "path": path.parent().unwrap().canonicalize().unwrap().join(task.to_string()),
        "branch": branch,
        "base_commit": start,
        "saved_commit": null,
    });
    let key = format!("crewdeck.task-{task}.creating");
    git(&fixture.repo, &["config", &key, &record.to_string()]);
    let path = path.to_string_lossy();
    let add = [
        "worktree",
        "add",
        "-q",
        "--no-checkout",
        "-b",
        &branch,
        &path,
        &start,
    ];
    git(&fixture.repo, &add);

    let made = fixture.git.create_worktree(task, &earlier.branch).await;

    assert_eq!(read(&made.unwrap().path, "one.txt"), "one\n");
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
    let origin = fixture.root().join("origin.git");
    let origin_text = origin.to_string_lossy().into_owned();
    let start = "for last; do :; done\nexec sh -c \"$last\"";
    fixture.script(&fixture.repo, "tools/connect", "project", start);
    commit(&fixture.repo, "connect");
    git(
        fixture.root(),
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
    let checkout = fixture.root().join("checkout");
    git(
        fixture.root(),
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

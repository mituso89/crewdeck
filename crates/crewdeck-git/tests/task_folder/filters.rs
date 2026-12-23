use std::fs;
use std::path::Path;
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Error, Git, SyncOutcome, TaskWorktree};
use crewdeck_types::{SavedStart, TaskId};

use crate::support::*;

fn use_filter(fixture: &Fixture, files: &str, clean: &str, smudge: &str) {
    write(
        &fixture.repo,
        ".gitattributes",
        &format!("{files} filter=f\n"),
    );
    git(&fixture.repo, &["config", "filter.f.clean", clean]);
    git(&fixture.repo, &["config", "filter.f.smudge", smudge]);
    commit(&fixture.repo, "filter");
}

fn edit_later(dir: &Path, relative: &str, content: &str) {
    assert_eq!(read(dir, relative).len(), content.len());
    std::thread::sleep(Duration::from_millis(1100));
    write(dir, relative, content);
}

fn stored(repo: &Path, commit: &str, relative: &str) -> String {
    git(repo, &["show", &format!("{commit}:{relative}")])
}

async fn dirty(fixture: &Fixture, worktree: &TaskWorktree) -> Vec<String> {
    let inspection = fixture.git.inspect(worktree).await.unwrap();
    let files = inspection.dirty_files.into_iter();
    files.map(|file| file.path).collect()
}

async fn stopped(fixture: &Fixture, worktree: &TaskWorktree) -> (String, Vec<String>) {
    match fixture.git.inspect(worktree).await.unwrap_err() {
        Error::FilterStopped { reason, files, .. } => (reason, files),
        other => (other.to_string(), Vec::new()),
    }
}

#[tokio::test]
async fn a_filter_uses_the_project_folder_and_never_the_task_folder() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "sh tools/clean", "sh tools/smudge");
    let worktree = fixture.task().await;
    assert_eq!(read(&worktree.path, "work.txt"), "start\n");
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    assert_eq!(stored(&fixture.repo, &task_head, "work.txt"), "WORK");

    let again = fixture.use_every_call(&worktree).await;

    let kept = Git::kept_ref(worktree.task_id);
    assert_eq!(stored(&fixture.repo, &kept, "unfinished.txt"), "UNFINISHED");
    assert!(!again.path.exists());
}

#[tokio::test]
async fn a_changed_filter_program_in_a_task_folder_never_runs() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "sh tools/clean", "sh tools/smudge");
    let worktree = fixture.task().await;
    let path = &worktree.path;
    write(path, "work.txt", "work\n");
    commit(path, "work");
    for tool in ["tools/clean", "tools/smudge"] {
        fixture.script(path, tool, "filter", "cat");
        git(path, &["update-index", "--assume-unchanged", tool]);
    }
    rewrite_later(path, "work.txt");
    let head = head(path);
    let next = child_commit(&fixture.repo, &head);
    fixture.ran();

    let (reason, files) = stopped(&fixture, &worktree).await;

    fixture.assert_quiet("inspect");
    assert!(reason.contains("`tools/clean`"), "{reason}");
    assert_eq!(files, ["work.txt"]);
    let blocked = fixture.git.apply_task_branch(&worktree, &next, &[]).await;
    fixture.assert_quiet("cloud work");
    assert!(
        matches!(&blocked, Err(Error::FilterBlocksUpdate { files, .. }) if files == &["cloud.txt"]),
        "{blocked:?}"
    );
    write(path, "unfinished.txt", "unfinished\n");
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();
    fixture.assert_quiet("discard");
    assert_eq!(
        stored(&fixture.repo, &report.saved_head, "unfinished.txt"),
        "unfinished"
    );
    assert!(!worktree.path.exists());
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

    assert!(dirty(&fixture, &worktree).await.is_empty());

    fixture.use_every_call(&worktree).await;
    let kept = Git::kept_ref(worktree.task_id);
    assert_eq!(stored(&fixture.repo, &kept, "unfinished.txt"), "UNFINISHED");
}

#[tokio::test]
async fn a_filter_program_missing_from_the_project_folder_stops_the_work() {
    let fixture = Fixture::new();
    upper_case_filter(&fixture, "sh tools/clean", "sh tools/smudge");
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    let task_head = commit(&worktree.path, "work");
    edit_later(&worktree.path, "work.txt", "more\n");
    fs::remove_file(fixture.repo.join("tools/clean")).unwrap();

    let (reason, files) = stopped(&fixture, &worktree).await;
    fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();

    assert!(reason.contains("`tools/clean`"), "{reason}");
    assert_eq!(files, ["work.txt"]);
    assert_eq!(read(&worktree.path, "work.txt"), "more\n");
    assert_eq!(head(&worktree.path), task_head);
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();
    assert_eq!(
        stored(&fixture.repo, &report.saved_head, "work.txt"),
        "more"
    );
}

#[cfg(unix)]
async fn the_task_file_is_used(clean: &str, name: &str) {
    let fixture = Fixture::new();
    write(&fixture.repo, "tools/clean", "sed -f rules \"$1\"\n");
    write(&fixture.repo, "rules", "s/limit/LIMIT/\n");
    write(&fixture.repo, name, "limit = 10\n");
    use_filter(&fixture, "*.txt", clean, "cat");
    let worktree = fixture.task().await;
    let nothing = Vec::<String>::new();
    assert_eq!(dirty(&fixture, &worktree).await, nothing, "{clean}");
    write(&worktree.path, name, "limit = 50\n");
    let done = commit(&worktree.path, "work");
    rewrite_later(&worktree.path, name);
    assert_eq!(dirty(&fixture, &worktree).await, nothing, "{clean}");

    edit_later(&worktree.path, name, "limit = 99\n");

    assert_eq!(dirty(&fixture, &worktree).await, [name], "{clean}");
    let refused = fixture.git.discard(&worktree, DiscardUncommitted::No).await;
    assert!(
        matches!(refused, Err(Error::WorktreeDirty { .. })),
        "{clean}: {refused:?}"
    );
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();
    let kept = |commit: &str| stored(&fixture.repo, commit, name).to_lowercase();
    assert_eq!(kept(&report.saved_head), "limit = 99", "{clean}");
    assert_eq!(kept(&done), "limit = 50", "{clean}");
    assert_eq!(read(&fixture.repo, name), "limit = 10\n");
    let left = fs::read_dir(fixture.repo.join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("crewdeck"))
        .collect::<Vec<_>>();
    assert_eq!(left, nothing, "{clean}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_filter_that_opens_its_file_gets_the_file_of_the_task() {
    const ODD: &str = "a dir/it's \"100%f\" $x/li mits.txt";
    let mut cases = tokio::task::JoinSet::new();
    for (clean, name) in [
        ("cat %f", "limits.txt"),
        ("sh tools/clean %f", "limits.txt"),
        ("cat %f", ODD),
        ("cat ./%f", ODD),
        ("sh -c \"cat %f\"", "a dir/limits.txt"),
        ("cat \"$PWD\"/%f", ODD),
        ("cat \"$(git rev-parse --show-toplevel)\"/%f", ODD),
        ("tr a-z A-Z < %f", ODD),
        ("sh tools/clean %f", ODD),
        ("sed -f rules -- %f", ODD),
        ("if [ -f %f ]; then cat %f; else echo missing; fi", ODD),
    ] {
        cases.spawn(the_task_file_is_used(clean, name));
    }
    while let Some(case) = cases.join_next().await {
        case.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_filter_that_would_read_the_project_folders_file_stops_the_work() {
    for clean in [
        "cat %f.txt".to_owned(),
        "cat \"$HOME\"/%f".to_owned(),
        "sh -c 'cd / && cat '%f".to_owned(),
        "cat tools/../%f".to_owned(),
        "sh tools/beside %f".to_owned(),
        "cat PROJECT/%f".to_owned(),
        "cd PROJECT && cat %f".to_owned(),
    ] {
        let fixture = Fixture::new();
        let project = fixture.repo.to_string_lossy().replace('%', "%%");
        let project = format!("'{}'", project.replace('\'', r"'\''"));
        let clean = clean.replace("PROJECT", &project);
        write(
            &fixture.repo,
            "tools/beside",
            "cat \"$(dirname \"$0\")/../$1\"\n",
        );
        write(&fixture.repo, "limits.txt", "limit = 10\n");
        commit(&fixture.repo, "limits");
        let worktree = fixture.task().await;
        write(
            &fixture.repo,
            ".git/info/attributes",
            "limits.txt filter=f\n",
        );
        git(&fixture.repo, &["config", "filter.f.clean", &clean]);
        edit_later(&worktree.path, "limits.txt", "limit = 99\n");

        let error = match fixture.git.inspect(&worktree).await {
            Err(error) => error,
            Ok(seen) => panic!("{clean}: {:?}", seen.dirty_files),
        };
        fixture
            .git
            .discard(&worktree, DiscardUncommitted::No)
            .await
            .unwrap_err();

        let error = error.to_string();
        assert!(error.contains("limits.txt"), "{clean}: {error}");
        assert_eq!(read(&worktree.path, "limits.txt"), "limit = 99\n");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_filter_that_is_not_required_may_fail_as_before() {
    let fixture = Fixture::new();
    write(&fixture.repo, "limits.txt", "limit = 10\n");
    use_filter(
        &fixture,
        "limits.txt",
        "grep -q 99 %f && cat %f",
        "false %f",
    );
    let worktree = fixture.task().await;
    assert_eq!(read(&worktree.path, "limits.txt"), "limit = 10\n");
    rewrite_later(&worktree.path, "limits.txt");
    assert!(dirty(&fixture, &worktree).await.is_empty());

    edit_later(&worktree.path, "limits.txt", "limit = 88\n");

    assert_eq!(dirty(&fixture, &worktree).await, ["limits.txt"]);
}

#[tokio::test]
async fn a_task_that_changes_its_own_filter_can_be_finished() {
    for (file, clean) in [
        ("tools/clean", "sh tools/clean"),
        ("rules", "sed -f rules"),
        ("rules", "sh tools/indirect"),
    ] {
        let fixture = Fixture::new();
        let text = |word: &str| match file {
            "rules" => format!("s/x/{word}/\n"),
            _ => format!("sed s/x/{word}/\n"),
        };
        write(&fixture.repo, "tools/indirect", "sed -f rules\n");
        write(&fixture.repo, file, &text("OLD"));
        write(&fixture.repo, "limits.txt", "a x\n");
        use_filter(&fixture, "limits.txt", clean, "cat");
        let worktree = fixture.task().await;
        write(&worktree.path, file, &text("NEW"));
        write(&worktree.path, "limits.txt", "b x\n");
        let done = commit(&worktree.path, "work");
        rewrite_later(&worktree.path, "limits.txt");

        let (reason, files) = stopped(&fixture, &worktree).await;

        assert!(reason.contains(&format!("`{file}`")), "{clean}: {reason}");
        assert_eq!(files, ["limits.txt"], "{clean}");
        std::thread::sleep(Duration::from_millis(1100));
        assert_eq!(quiet_git(&worktree.path, &["status", "--porcelain"]), "");
        assert!(dirty(&fixture, &worktree).await.is_empty(), "{clean}");
        fixture.git.land(&worktree).await.unwrap();
        assert_eq!(head(&fixture.repo), done);
        fixture
            .git
            .discard(&worktree, DiscardUncommitted::No)
            .await
            .unwrap();
        assert!(!worktree.path.exists());
    }
}

#[tokio::test]
async fn discarding_work_whose_filter_changed_keeps_every_byte() {
    let fixture = Fixture::new();
    write(&fixture.repo, "rules", "/secret/d\n");
    write(&fixture.repo, "limits.txt", "limit = 10\n");
    write(&fixture.repo, "other.txt", "other\n");
    use_filter(&fixture, "*.txt", "sed -f rules", "cat");
    let worktree = fixture.task().await;
    write(&worktree.path, "rules", "/nothing/d\n");
    write(&worktree.path, "limits.txt", "limit = 50\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "other.txt");
    write(&worktree.path, "limits.txt", "limit = 50\nsecret\n");

    stopped(&fixture, &worktree).await;
    fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();

    let kept = |name: &str| stored(&fixture.repo, &report.saved_head, name);
    assert_eq!(kept("limits.txt"), "limit = 50\nsecret");
    assert_eq!(kept("other.txt"), "other");
    let saved = SavedStart {
        from_task_id: worktree.task_id,
        base: "main".to_owned(),
        head: head(&fixture.repo),
        start: report.saved_head.clone(),
    };
    let again = fixture
        .git
        .create_worktree_from_saved(TaskId::new(), &saved)
        .await
        .unwrap();
    assert_eq!(read(&again.path, "limits.txt"), "limit = 50\nsecret\n");
}

#[tokio::test]
async fn cloud_work_is_not_written_with_another_version_of_the_filter() {
    let fixture = Fixture::new();
    write(&fixture.repo, "rules", "s/a/b/\n");
    use_filter(&fixture, "cloud.txt", "cat", "sed -f rules");
    let worktree = fixture.task().await;
    write(&worktree.path, "rules", "s/a/c/\n");
    let task_head = commit(&worktree.path, "work");
    let next = child_commit(&fixture.repo, &task_head);

    let error = fixture
        .git
        .apply_task_branch(&worktree, &next, &[])
        .await
        .unwrap_err();

    assert!(
        matches!(&error, Error::FilterBlocksUpdate { reason, files, .. }
            if reason.contains("`rules`") && files == &["cloud.txt"]),
        "{error}"
    );
    assert_eq!(head(&worktree.path), task_head);
    quiet_git(&worktree.path, &["merge", "-q", "--ff-only", &next]);
    let synced = fixture.git.apply_task_branch(&worktree, &next, &[]).await;
    assert_eq!(synced.unwrap(), SyncOutcome::Unchanged);
}

#[tokio::test]
async fn programs_in_the_tasks_own_git_settings_never_run() {
    for (key, value) in [
        ("filter.f.clean", "sh tools/own"),
        ("filter.f.smudge", "sh tools/own"),
        ("filter.f.process", "sh tools/own"),
        ("filter.other.clean", "sh tools/own"),
        ("credential.helper", "!sh tools/own"),
        ("core.sshCommand", "sh tools/own"),
    ] {
        let fixture = Fixture::new();
        git(
            &fixture.repo,
            &["config", "extensions.worktreeConfig", "true"],
        );
        use_filter(&fixture, "work.txt", "tr a-z A-Z", "tr A-Z a-z");
        fixture.script(&fixture.repo, "ignored/own", "own settings", "cat");
        let worktree = fixture.task().await;
        write(&worktree.path, "work.txt", "work\n");
        commit(&worktree.path, "work");
        let value = value.replace("tools/own", "ignored/own");
        git(&worktree.path, &["config", "--worktree", key, &value]);
        if key == "filter.other.clean" {
            write(
                &fixture.repo,
                ".git/info/attributes",
                "work.txt filter=other\n",
            );
        }
        rewrite_later(&worktree.path, "work.txt");
        fixture.ran();

        let inspected = fixture.git.inspect(&worktree).await;

        fixture.assert_quiet(key);
        if key.starts_with("filter.") {
            let error = inspected.unwrap_err();
            assert!(
                matches!(&error, Error::FilterStopped { reason, .. }
                    if reason.contains("the task's own Git settings")),
                "{key}: {error}"
            );
        } else {
            assert_eq!(inspected.unwrap().dirty_files, []);
        }
        let _ = fixture.git.has_ignored_files(&worktree.path).await;
        let next = child_commit(&fixture.repo, &head(&worktree.path));
        let _ = fixture.git.apply_task_branch(&worktree, &next, &[]).await;
        let _ = fixture.git.move_unstarted_worktree(&worktree, "main").await;
        fixture.assert_quiet(key);
        write(&worktree.path, "work.txt", "unfinished\n");
        let report = fixture
            .git
            .discard(&worktree, DiscardUncommitted::Yes)
            .await
            .unwrap();
        fixture.assert_quiet(key);
        let kept = stored(&fixture.repo, &report.saved_head, "work.txt");
        assert_eq!(kept.to_lowercase(), "unfinished", "{key}");
    }
}

#[tokio::test]
async fn the_same_filter_repeated_in_the_tasks_own_settings_keeps_working() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    use_filter(&fixture, "work.txt", "tr a-z A-Z", "tr A-Z a-z");
    let worktree = fixture.task().await;
    git(
        &worktree.path,
        &["config", "--worktree", "filter.f.clean", "tr a-z A-Z"],
    );
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "work.txt");

    assert!(dirty(&fixture, &worktree).await.is_empty());
}

#[tokio::test]
async fn a_filter_that_looks_for_the_top_folder_finds_the_project() {
    let fixture = Fixture::new();
    fixture.script(&fixture.repo, "tools/clean", "project", "tr a-z A-Z");
    use_filter(
        &fixture,
        "work.txt",
        "sh \"$(git rev-parse --show-toplevel)\"/tools/clean",
        "tr A-Z a-z",
    );
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    fixture.script(&worktree.path, "tools/clean", "task", "tr a-z A-Z");
    rewrite_later(&worktree.path, "work.txt");
    fixture.ran();

    let _ = fixture.git.inspect(&worktree).await;

    assert!(!fixture.ran().contains("task"));
}

#[tokio::test]
async fn a_filter_that_only_needs_the_name_uses_the_projects_rules() {
    let fixture = Fixture::new();
    fixture.script(
        &fixture.repo,
        "tools/format",
        "format",
        "test \"$1\" = --stdin-filepath && test \"${2%.txt}\" = work && tr a-z A-Z",
    );
    use_filter(
        &fixture,
        "work.txt",
        "sh tools/format --stdin-filepath %f",
        "tr A-Z a-z",
    );
    git(&fixture.repo, &["config", "filter.f.required", "true"]);
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    rewrite_later(&worktree.path, "work.txt");
    assert!(dirty(&fixture, &worktree).await.is_empty());

    edit_later(&worktree.path, "work.txt", "more\n");

    assert_eq!(dirty(&fixture, &worktree).await, ["work.txt"]);
}

const LONG_RUNNING: &str = r#"use strict;
binmode STDIN; binmode STDOUT; $| = 1;
sub packet {
    my $size;
    return undef unless read(STDIN, $size, 4) == 4;
    return '' if hex($size) == 0;
    read(STDIN, my $data, hex($size) - 4);
    return $data;
}
sub list { my @all; while (length(my $one = packet() // exit 0)) { push @all, $one } return @all }
sub answer { print sprintf('%04x', length($_) + 4) . $_ for @_; print '0000' }
list(); answer("git-filter-server\n", "version=2\n");
list(); answer("capability=clean\n", "capability=smudge\n");
while (1) {
    my %asked = map { chomp; split /=/, $_, 2 } list();
    my $text = join '', list();
    if (@ARGV) {
        open my $file, '<', $asked{pathname} or die 'cannot open the file';
        local $/; $text = <$file>;
    }
    $text = $asked{command} eq 'clean' ? uc $text : lc $text;
    answer("status=success\n"); answer($text); print '0000';
}
"#;

#[tokio::test]
async fn a_long_running_filter_works_on_what_git_sends_and_never_on_the_project_folders_file() {
    let fixture = Fixture::new();
    write(&fixture.repo, "tools/filter.pl", LONG_RUNNING);
    git(
        &fixture.repo,
        &["config", "filter.f.process", "perl tools/filter.pl"],
    );
    use_filter(&fixture, "work.txt", "false", "false");
    git(&fixture.repo, &["config", "filter.f.required", "true"]);
    let worktree = fixture.task().await;
    assert_eq!(read(&worktree.path, "work.txt"), "start\n");
    write(&worktree.path, "work.txt", "ready\n");
    let done = commit(&worktree.path, "work");
    assert_eq!(stored(&fixture.repo, &done, "work.txt"), "READY");
    rewrite_later(&worktree.path, "work.txt");
    assert!(dirty(&fixture, &worktree).await.is_empty());
    edit_later(&worktree.path, "work.txt", "later\n");
    assert_eq!(dirty(&fixture, &worktree).await, ["work.txt"]);

    git(
        &fixture.repo,
        &["config", "filter.f.process", "perl tools/filter.pl by-name"],
    );
    let error = fixture.git.inspect(&worktree).await.unwrap_err();

    assert!(error.to_string().contains("Git filter f failed"), "{error}");
    assert_eq!(read(&worktree.path, "work.txt"), "later\n");
}

#[tokio::test]
async fn a_changed_settings_file_of_a_formatter_is_named() {
    let fixture = Fixture::new();
    write(&fixture.repo, ".catrc", "one\n");
    write(&fixture.repo, ".catalog", "one\n");
    use_filter(&fixture, "work.txt", "cat", "cat");
    let worktree = fixture.task().await;
    write(&worktree.path, ".catalog", "two\n");
    commit(&worktree.path, "unrelated");
    rewrite_later(&worktree.path, "work.txt");
    assert!(dirty(&fixture, &worktree).await.is_empty());

    write(&worktree.path, ".catrc", "two\n");
    commit(&worktree.path, "settings");
    rewrite_later(&worktree.path, "work.txt");

    let (reason, files) = stopped(&fixture, &worktree).await;
    assert!(reason.contains("`.catrc`"), "{reason}");
    assert_eq!(files, ["work.txt"]);
}

#[cfg(windows)]
#[tokio::test]
async fn a_filter_that_opens_its_file_stops_the_work_on_windows() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&fixture.repo, ".git/info/attributes", "work.txt filter=f\n");
    git(&fixture.repo, &["config", "filter.f.clean", "cat %f"]);
    edit_later(&worktree.path, "work.txt", "other\n");

    let (reason, files) = stopped(&fixture, &worktree).await;

    assert!(
        reason.contains("reads the file of the task folder"),
        "{reason}"
    );
    assert_eq!(files, ["work.txt"]);
}

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::Path;

use crewdeck_git::{DiscardUncommitted, Git};
use crewdeck_types::TaskId;

use crate::support::*;

async fn ordinary_work(fixture: &Fixture, git: &Git) {
    let repo = git.repo().to_path_buf();
    let worktree = git.create_worktree(TaskId::new(), "main").await.unwrap();
    let path = &worktree.path;
    assert_eq!(read(path, "work.txt"), read(&repo, "work.txt"));
    rewrite_later(path, "work.txt");
    let inspection = git.inspect(&worktree).await.unwrap();
    assert_eq!(inspection.dirty_files, []);
    assert_eq!(inspection.ahead_of_base, 0);

    write(path, "new.txt", "new\n");
    let inspection = git.inspect(&worktree).await.unwrap();
    assert_eq!(inspection.dirty_files.len(), 1);
    git.discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();
    let task_head = commit(path, "work");
    git.land(&worktree).await.unwrap();
    assert_eq!(head(&repo), task_head);
    assert_eq!(read(&repo, "new.txt"), "new\n");
    fixture.ran();
    git.discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();
    assert!(!path.exists());
}

fn configure(repo: &Path, settings: &[(&str, &str)]) {
    for (key, value) in settings {
        git(repo, &["config", key, value]);
    }
}

#[tokio::test]
async fn a_project_with_common_settings_keeps_working() {
    for settings in [
        &[][..],
        &[("worktree.useRelativePaths", "true")],
        &[("core.untrackedCache", "true")],
        &[("feature.manyFiles", "true")],
        &[("core.splitIndex", "true")],
        &[("core.autocrlf", "input")],
        &[("extensions.worktreeConfig", "true")],
    ] {
        let fixture = Fixture::new();
        configure(&fixture.repo, settings);
        ordinary_work(&fixture, &fixture.git).await;
    }
}

async fn inspected_and_discarded(fixture: &Fixture) {
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");

    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();

    assert_eq!(inspection.dirty_files.len(), 1);
    let kept = git(
        &fixture.repo,
        &["show", &format!("{}:work.txt", report.saved_head)],
    );
    assert_eq!(kept, "work");
    assert!(!worktree.path.exists());
}

#[tokio::test]
async fn a_project_with_a_separate_git_folder_can_be_inspected_and_discarded() {
    let fixture = Fixture::new();
    let separate = fixture.root().join("separate.git");
    git(
        &fixture.repo,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            &separate.to_string_lossy(),
        ],
    );
    inspected_and_discarded(&fixture).await;
}

#[tokio::test]
async fn a_project_that_is_a_linked_worktree_keeps_working() {
    let fixture = Fixture::new();
    let linked = fixture.root().join("linked");
    git(&fixture.repo, &["checkout", "-q", "-b", "other"]);
    git(
        &fixture.repo,
        &["worktree", "add", "-q", &linked.to_string_lossy(), "main"],
    );
    ordinary_work(&fixture, &Git::new(linked, fixture.git.worktrees())).await;
}

#[tokio::test]
async fn a_sparse_project_keeps_working() {
    let fixture = Fixture::new();
    write(&fixture.repo, "left out/inner.txt", "inner\n");
    commit(&fixture.repo, "folder");
    git(
        &fixture.repo,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/left out/"],
    );
    ordinary_work(&fixture, &fixture.git).await;
}

#[tokio::test]
async fn shallow_and_partial_clones_keep_working() {
    for option in ["--depth=1", "--filter=blob:none"] {
        let fixture = Fixture::new();
        configure(
            &fixture.repo,
            &[
                ("uploadpack.allowFilter", "true"),
                ("uploadpack.allowAnySHA1InWant", "true"),
            ],
        );
        write(&fixture.repo, "work.txt", "second\n");
        commit(&fixture.repo, "second");
        let clone = fixture.root().join("clone");
        let origin = fixture.repo.to_string_lossy().replace('\\', "/");
        let origin = format!("file://{origin}").replace('%', "%25");
        git(
            fixture.root(),
            &[
                "clone",
                "-q",
                "-c",
                SAME_LINE_ENDS,
                option,
                &origin,
                &clone.to_string_lossy(),
            ],
        );
        configure(
            &clone,
            &[("user.name", "t"), ("user.email", "t@example.test")],
        );
        ordinary_work(&fixture, &Git::new(clone, fixture.git.worktrees())).await;
    }
}

#[tokio::test]
async fn landing_runs_the_projects_own_hooks() {
    for (folder, tracked) in [
        (".git/hooks", false),
        (".husky/_", false),
        (".githooks", true),
    ] {
        let fixture = Fixture::new();
        if folder != ".git/hooks" {
            configure(&fixture.repo, &[("core.hooksPath", folder)]);
        }
        fixture.script(&fixture.repo, &format!("{folder}/post-merge"), "own", "");
        if tracked {
            commit(&fixture.repo, "hooks");
        } else {
            write(&fixture.repo, ".git/info/exclude", ".husky/\n");
        }
        let worktree = fixture.task().await;
        write(&worktree.path, "work.txt", "work\n");
        commit(&worktree.path, "work");
        fixture.ran();

        fixture.git.land(&worktree).await.unwrap();

        assert_eq!(fixture.ran(), "own\n", "{folder}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_project_whose_git_folder_is_a_link_can_be_inspected_and_discarded() {
    let fixture = Fixture::new();
    let real = fixture.root().join("real.git");
    fs::rename(fixture.repo.join(".git"), &real).unwrap();
    symlink(&real, fixture.repo.join(".git")).unwrap();
    inspected_and_discarded(&fixture).await;
}

#[cfg(unix)]
#[tokio::test]
async fn projects_and_data_folders_behind_links_or_with_odd_names_keep_working() {
    const ODD: &str = "a=b\\c \u{e9}$x\"q\" -y%s\nz";
    for (project, trees) in [
        ("project link", "crewdeck worktrees"),
        (ODD, "crewdeck worktrees"),
        ("project link", "data link/worktrees"),
        ("project link", ODD),
    ] {
        let fixture = Fixture::new();
        let temp = fixture.root();
        if project == ODD {
            fs::rename(&fixture.repo, temp.join(ODD)).unwrap();
        } else {
            symlink(&fixture.repo, temp.join(project)).unwrap();
        }
        fs::create_dir(temp.join("real data")).unwrap();
        symlink(temp.join("real data"), temp.join("data link")).unwrap();
        ordinary_work(&fixture, &Git::new(temp.join(project), temp.join(trees))).await;
    }
}

async fn use_git_data_stored_as(format: &str) {
    let fixture = Fixture::new();
    let repo = &fixture.repo;
    match format {
        "reftable" => {
            let args = ["refs", "migrate", "--ref-format=reftable"];
            if !git_output(repo, &args).status.success() {
                return;
            }
        }
        "sha256" => {
            fs::rename(repo.join(".git"), fixture.root().join("sha1.git")).unwrap();
            let args = ["init", "-q", "-b", "main", "--object-format=sha256"];
            git(repo, &args);
            use_test_settings(repo);
            commit(repo, "initial");
        }
        "borrowed" => {
            let lender = fixture.root().join("lender");
            fs::create_dir(&lender).unwrap();
            git(&lender, &["init", "-q", "-b", "main"]);
            let objects = lender.join(".git/objects");
            fs::remove_dir_all(&objects).unwrap();
            fs::rename(repo.join(".git/objects"), &objects).unwrap();
            let relative = "../../../lender/.git/objects\n";
            write(repo, ".git/objects/info/alternates", relative);
        }
        _ => {}
    }
    let task = fixture.task().await;
    write(&task.path, "one.txt", "one\n");
    let own_head = commit(&task.path, "one");
    let other = fixture.task().await;
    let second = fixture.root().join("second");
    quiet_git(repo, &["checkout", "-q", "--detach"]);
    let add = ["worktree", "add", "-q", &second.to_string_lossy(), "main"];
    git(repo, &add);
    if format == "packed" {
        git(repo, &["pack-refs", "--all", "--prune"]);
    }

    fixture.git.land(&task).await.unwrap();

    assert_eq!(quiet_git(repo, &["rev-parse", "main"]), own_head);
    assert_eq!(read(&second, "one.txt"), "one\n");
    let logged = quiet_git(repo, &["log", "-g", "-1", "--format=%H", "main"]);
    assert_eq!(logged, own_head);
    fixture.use_every_call(&other).await;
    let problems = git(repo, &["fsck", "--no-dangling", "--no-progress"]);
    assert_eq!(problems, "");
    assert_eq!(copies_of_settings(&fixture), 0);
}

#[tokio::test]
async fn a_project_with_refs_in_tables_keeps_working() {
    use_git_data_stored_as("reftable").await;
}

#[tokio::test]
async fn a_project_with_sha256_names_keeps_working() {
    use_git_data_stored_as("sha256").await;
}

#[tokio::test]
async fn a_project_with_packed_refs_keeps_working() {
    use_git_data_stored_as("packed").await;
}

#[tokio::test]
async fn a_project_that_borrows_git_objects_keeps_working() {
    use_git_data_stored_as("borrowed").await;
}

use std::path::{Path, PathBuf};

use crewdeck_git::{Error, Git, TaskWorktree};

use crate::support::*;

fn other_checkout(fixture: &Fixture) -> PathBuf {
    let checkout = fixture.root().join("another checkout");
    let path = checkout.to_string_lossy().into_owned();
    git(&fixture.repo, &["switch", "-q", "-c", "elsewhere"]);
    git(&fixture.repo, &["worktree", "add", "-q", &path, "main"]);
    rewrite_later(&checkout, "work.txt");
    fixture.ran();
    checkout
}

async fn finished_task(fixture: &Fixture) -> (TaskWorktree, String) {
    let worktree = fixture.task().await;
    write(&worktree.path, "new.txt", "new\n");
    let done = commit(&worktree.path, "new file");
    (worktree, done)
}

fn hooks(fixture: &Fixture, dir: &Path, relative: &str, label: &str) {
    for hook in ["post-merge", "post-index-change", "reference-transaction"] {
        fixture.script(dir, &format!("{relative}/{hook}"), label, "true");
    }
}

fn assert_landed(checkout: &Path, done: &str) {
    assert_eq!(head(checkout), done);
    assert_eq!(read(checkout, "new.txt"), "new\n");
    let changed = quiet_git(checkout, &["status", "--porcelain", "--untracked-files=no"]);
    assert_eq!(changed, "");
}

#[tokio::test]
async fn landing_into_another_checkout_runs_no_hooks() {
    for hooks_path in [None, Some("tools/hooks")] {
        let fixture = Fixture::new();
        if let Some(hooks_path) = hooks_path {
            git(&fixture.repo, &["config", "core.hooksPath", hooks_path]);
        }
        let (worktree, done) = finished_task(&fixture).await;
        let checkout = other_checkout(&fixture);
        hooks(&fixture, &checkout, "tools/hooks", "other checkout");
        let of_project = hooks_path.unwrap_or(".git/hooks");
        hooks(&fixture, &fixture.repo, of_project, "project folder");
        git(&fixture.repo, &["config", "hook.own.event", "post-merge"]);
        git(&fixture.repo, &["config", "hook.own.command", "tools/own"]);
        fixture.script(&checkout, "tools/own", "other checkout", "true");
        fixture.ran();

        fixture.git.land(&worktree).await.unwrap();

        fixture.assert_quiet("land");
        assert_landed(&checkout, &done);
    }
}

#[tokio::test]
async fn landing_into_the_project_folder_still_runs_its_hooks() {
    let fixture = Fixture::new();
    let (worktree, done) = finished_task(&fixture).await;
    hooks(&fixture, &fixture.repo, ".git/hooks", "own hook");

    fixture.git.land(&worktree).await.unwrap();

    assert!(fixture.ran().contains("own hook"));
    assert_landed(&fixture.repo, &done);
}

#[tokio::test]
async fn landing_into_another_checkout_starts_no_file_monitor() {
    let fixture = Fixture::new();
    let (worktree, done) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    git(
        &fixture.repo,
        &["config", "core.fsmonitor", "tools/monitor"],
    );
    fixture.script(&checkout, "tools/monitor", "monitor", "true");

    fixture.git.land(&worktree).await.unwrap();

    fixture.assert_quiet("land");
    assert_landed(&checkout, &done);
}

#[tokio::test]
async fn landing_into_another_checkout_starts_no_filter_from_it() {
    let fixture = Fixture::new();
    let (worktree, _) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    let before = head(&checkout);
    for command in ["clean", "smudge"] {
        let key = format!("filter.f.{command}");
        git(&fixture.repo, &["config", &key, "tools/filter"]);
    }
    fixture.script(&checkout, "tools/filter", "filter", "cat");
    write(&checkout, ".gitattributes", "*.txt filter=f\n");
    rewrite_later(&checkout, "work.txt");

    let landed = fixture.git.land(&worktree).await;

    assert!(
        matches!(landed, Err(Error::FilterNotRun { .. })),
        "{landed:?}"
    );
    fixture.assert_quiet("land");
    assert_eq!(head(&checkout), before);
    assert!(!checkout.join("new.txt").exists());
}

#[tokio::test]
async fn a_setting_that_only_another_checkout_has_stops_the_landing() {
    for (key, value) in [
        ("core.hooksPath", "tools/hooks"),
        ("core.fsmonitor", "tools/program"),
        ("core.sshCommand", "tools/program"),
        ("credential.helper", "!tools/program"),
        ("filter.f.clean", "tools/program"),
        ("gpg.program", "tools/program"),
        ("hook.h.command", "tools/program"),
        ("remote.origin.url", "ext::tools/program"),
    ] {
        let fixture = Fixture::new();
        git(
            &fixture.repo,
            &["config", "extensions.worktreeConfig", "true"],
        );
        let (worktree, _) = finished_task(&fixture).await;
        let checkout = other_checkout(&fixture);
        let before = head(&checkout);
        hooks(&fixture, &checkout, "tools/hooks", "hook");
        fixture.script(&checkout, "tools/program", "program", "true");
        quiet_git(&checkout, &["config", "--worktree", key, value]);
        fixture.ran();

        let refused = fixture.git.land(&worktree).await.unwrap_err();

        assert!(
            matches!(&refused, Error::CheckoutSettingRefused { path, .. } if path.ends_with("another checkout")),
            "{key}: {refused:?}"
        );
        assert!(
            refused.to_string().contains(&key.to_lowercase()),
            "{refused}"
        );
        fixture.assert_quiet(key);
        assert_eq!(quiet_git(&checkout, &["rev-parse", "HEAD"]), before);
        assert!(!checkout.join("new.txt").exists());
    }
}

#[tokio::test]
async fn a_signature_program_is_taken_from_the_project_folder() {
    let fixture = Fixture::new();
    let (worktree, _) = finished_task(&fixture).await;
    let signer = fixture.root().join("signer");
    fixture.script(
        fixture.root(),
        "signer",
        "signer",
        "cat > /dev/null\necho '[GNUPG:] SIG_CREATED ' >&2\nprintf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n'",
    );
    let signer = format!(
        "gpg.program={}",
        signer.to_string_lossy().replace('\\', "/")
    );
    quiet_git(
        &worktree.path,
        &["-c", &signer, "commit", "-q", "--amend", "--no-edit", "-S"],
    );
    let checkout = other_checkout(&fixture);
    let before = head(&checkout);
    git(&fixture.repo, &["config", "merge.verifySignatures", "true"]);
    git(&fixture.repo, &["config", "gpg.program", "tools/check"]);
    fixture.script(&checkout, "tools/check", "other checkout", "true");
    fixture.script(&fixture.repo, "tools/check", "project folder", "true");

    let landed = fixture.git.land(&worktree).await;

    assert!(landed.is_err(), "the signature is not a good one");
    assert_eq!(fixture.ran(), "project folder\n");
    assert_eq!(head(&checkout), before);
}

#[tokio::test]
async fn a_project_setting_that_names_another_checkout_starts_nothing_from_it() {
    let fixture = Fixture::new();
    let (worktree, done) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    hooks(&fixture, &checkout, "tools/hooks", "hook");
    fixture.script(&checkout, "tools/program", "program", "true");
    let named = |name: &str| {
        let path = checkout.join(name).to_string_lossy().replace('\\', "/");
        format!("'{path}'")
    };
    let hooks_path = named("tools/hooks").replace('\'', "");
    git(&fixture.repo, &["config", "core.hooksPath", &hooks_path]);
    let program = named("tools/program");
    quiet_git(&fixture.repo, &["config", "core.sshCommand", &program]);

    let refused = fixture.git.land(&worktree).await;
    assert!(
        matches!(&refused, Err(Error::ProgramInCheckout { setting, .. }) if setting == "core.sshcommand"),
        "{refused:?}"
    );
    quiet_git(&fixture.repo, &["config", "--unset", "core.sshCommand"]);
    fixture.ran();
    fixture.git.land(&worktree).await.unwrap();

    fixture.assert_quiet("land");
    git(&fixture.repo, &["config", "--unset", "core.hooksPath"]);
    assert_landed(&checkout, &done);
}

#[tokio::test]
async fn another_checkout_is_recognised_in_different_written_forms() {
    let fixture = Fixture::new();
    let (worktree, done) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    fixture.script(&checkout, "tools/program", "program", "true");
    let forms = written_forms(&fixture, &checkout.join("tools/program"));
    for form in forms.iter().filter(|form| !form.starts_with(['%', ':'])) {
        for value in [form.clone(), format!("sh '{form}' %f")] {
            quiet_git(&fixture.repo, &["config", "core.sshCommand", &value]);
            let refused = fixture.git.land(&worktree).await;
            assert!(
                matches!(&refused, Err(Error::ProgramInCheckout { setting, .. }) if setting == "core.sshcommand"),
                "{value}: {refused:?}"
            );
        }
        quiet_git(&fixture.repo, &["config", "--unset", "core.sshCommand"]);
        for value in [as_helper(form), format!("!sh '{form}'")] {
            quiet_git(&fixture.repo, &["config", "credential.helper", &value]);
            let refused = fixture.git.land(&worktree).await;
            assert!(
                matches!(&refused, Err(Error::ProgramInCheckout { setting, .. }) if setting == "credential.helper"),
                "{value}: {refused:?}"
            );
        }
        quiet_git(&fixture.repo, &["config", "--unset", "credential.helper"]);
    }
    let ordinary = "ssh -i ~/.ssh/own~1";
    quiet_git(&fixture.repo, &["config", "core.sshCommand", ordinary]);
    fixture.git.land(&worktree).await.unwrap();
    assert_landed(&checkout, &done);
}

#[tokio::test]
async fn another_checkout_with_a_replaced_git_link_is_left_alone() {
    let fixture = Fixture::new();
    let (worktree, _) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    let before = head(&checkout);
    std::fs::remove_file(checkout.join(".git")).unwrap();
    git(&checkout, &["init", "-q", "-b", "main"]);

    let landed = fixture.git.land(&worktree).await;

    assert!(
        matches!(landed, Err(Error::CheckoutLinkReplaced { .. })),
        "{landed:?}"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "main"]), before);
    assert!(!checkout.join("new.txt").exists());
}

#[tokio::test]
async fn an_ordinary_second_checkout_of_the_user_still_lands() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    hooks(&fixture, &fixture.repo, ".git/hooks", "own hook");
    let (worktree, done) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    git(
        &checkout,
        &["config", "--worktree", "user.email", "me@example.test"],
    );
    write(&checkout, "notes.txt", "not tracked\n");
    fixture.ran();

    fixture.git.land(&worktree).await.unwrap();

    fixture.assert_quiet("land");
    assert_landed(&checkout, &done);
    assert_eq!(read(&checkout, "notes.txt"), "not tracked\n");
}

#[tokio::test]
async fn a_checkout_in_the_project_folder_named_like_its_branch_still_lands() {
    for (branch, description) in [
        ("hotfix", None),
        ("feature/x", None),
        ("hotfix", Some("work for hotfix only")),
    ] {
        let fixture = Fixture::new();
        git(&fixture.repo, &["branch", branch]);
        git(&fixture.repo, &["worktree", "add", "-q", branch, branch]);
        if let Some(description) = description {
            let key = format!("branch.{branch}.description");
            git(&fixture.repo, &["config", &key, description]);
        }
        let checkout = fixture.repo.join(branch);
        let worktree = fixture
            .git
            .create_worktree(crewdeck_types::TaskId::new(), branch)
            .await
            .unwrap();
        write(&worktree.path, "new.txt", "new\n");
        let done = commit(&worktree.path, "new file");

        let landed = fixture.git.land(&worktree).await;

        assert!(landed.is_ok(), "{branch} {description:?}: {landed:?}");
        assert_eq!(git(&fixture.repo, &["rev-parse", branch]), done);
        assert_landed(&checkout, &done);
    }
}

#[tokio::test]
async fn a_change_in_another_checkout_still_stops_the_landing() {
    let fixture = Fixture::new();
    let (worktree, _) = finished_task(&fixture).await;
    let checkout = other_checkout(&fixture);
    write(&checkout, "work.txt", "mine\n");

    let landed = fixture.git.land(&worktree).await;

    assert!(
        matches!(landed, Err(Error::BaseCheckoutDirty { .. })),
        "{landed:?}"
    );
    assert_eq!(read(&checkout, "work.txt"), "mine\n");
}

#[tokio::test]
async fn a_linked_project_folder_lands_into_the_main_checkout() {
    let fixture = Fixture::new();
    hooks(&fixture, &fixture.repo, ".git/hooks", "own hook");
    let project = fixture.repo.join("ignored/project");
    let path = project.to_string_lossy().into_owned();
    git(
        &fixture.repo,
        &["worktree", "add", "-q", "-b", "elsewhere", &path],
    );
    let own = Git::new(project, fixture.root().join("other worktrees"));
    let worktree = own
        .create_worktree(crewdeck_types::TaskId::new(), "main")
        .await
        .unwrap();
    write(&worktree.path, "new.txt", "new\n");
    let done = commit(&worktree.path, "new file");
    fixture.ran();

    own.land(&worktree).await.unwrap();

    fixture.assert_quiet("land");
    assert_landed(&fixture.repo, &done);
}

#[tokio::test]
async fn a_project_whose_git_data_is_kept_elsewhere_still_lands() {
    for layout in ["submodule of another repository", "separate Git folder"] {
        let fixture = Fixture::new();
        let root = fixture.root();
        let source = fixture.repo.to_string_lossy().into_owned();
        let project = if layout == "separate Git folder" {
            let data = root.join("git data").to_string_lossy().into_owned();
            git(&fixture.repo, &["init", "-q", "--separate-git-dir", &data]);
            fixture.repo.clone()
        } else {
            let outer = root.join("outer");
            std::fs::create_dir(&outer).unwrap();
            git(&outer, &["init", "-q", "-b", "main"]);
            let allowed = "protocol.file.allow=always";
            git(
                &outer,
                &[
                    "-c",
                    allowed,
                    "-c",
                    SAME_LINE_ENDS,
                    "submodule",
                    "add",
                    "-q",
                    &source,
                    "inner",
                ],
            );
            outer.join("inner")
        };
        for (key, value) in [
            ("user.name", "x"),
            ("user.email", "x@example.test"),
            ("core.autocrlf", "false"),
        ] {
            git(&project, &["config", key, value]);
        }
        let own = Git::new(project.clone(), root.join("other worktrees"));
        let worktree = own
            .create_worktree(crewdeck_types::TaskId::new(), "main")
            .await
            .unwrap();
        write(&worktree.path, "new.txt", "new\n");
        let done = commit(&worktree.path, "new file");

        let landed = own.land(&worktree).await;

        assert!(landed.is_ok(), "{layout}: {landed:?}");
        assert_landed(&project, &done);
    }
}

#[tokio::test]
async fn a_review_never_looks_into_an_old_submodule_folder() {
    let fixture = Fixture::new();
    let inner = fixture.repo.join("inner");
    std::fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "t"), ("user.email", "t@example.test")] {
        git(&inner, &["config", key, value]);
    }
    write(&inner, "note.txt", "old\n");
    let old = commit(&inner, "old");
    let entry = format!("160000,{old},inner");
    git(
        &fixture.repo,
        &["update-index", "--add", "--cacheinfo", &entry],
    );
    git(&fixture.repo, &["commit", "-q", "-m", "submodule"]);
    git(&fixture.repo, &["config", "diff.submodule", "diff"]);
    let worktree = fixture.task().await;
    let folder = worktree.path.join("inner");
    let source = inner.to_string_lossy();
    git(&worktree.path, &["clone", "-q", &source, "inner"]);
    fixture.script(&folder, "program", "inner", "");
    write(&folder, ".gitattributes", "* diff=own\n");
    let program = folder.join("program").to_string_lossy().replace('\\', "/");
    let program = format!("sh '{program}'");
    git(&folder, &["config", "diff.own.command", &program]);
    git(&worktree.path, &["rm", "-q", "--cached", "inner"]);
    write(&worktree.path, ".gitignore", "inner/\n");
    let head = commit(&worktree.path, "without the submodule");
    fixture.ran();

    fixture.git.inspect(&worktree).await.unwrap();
    let material = fixture
        .git
        .review_material(&worktree.path, "main", &head, "review")
        .await
        .unwrap();

    fixture.assert_quiet("review");
    let removed = format!("-Subproject commit {old}");
    assert!(material.diff.contains(&removed), "{}", material.diff);
}

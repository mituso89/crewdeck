use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use crewdeck_git::{DiscardUncommitted, Error, TaskWorktree};

use crate::support::*;

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn lose_an_object(worktree: &TaskWorktree) {
    write(&worktree.path, "sub/one.txt", "one\n");
    commit(&worktree.path, "folder");
    let lost = quiet_git(&worktree.path, &["rev-parse", "HEAD:sub"]);
    let objects = quiet_git(&worktree.path, &["rev-parse", "--git-path", "objects"]);
    let object = worktree
        .path
        .join(objects)
        .join(&lost[..2])
        .join(&lost[2..]);
    write(&worktree.path, "sub/two.txt", "two\n");
    quiet_git(&worktree.path, &["add", "-A"]);
    fs::remove_file(object).unwrap();
}

fn configure_task(worktree: &TaskWorktree, settings: &[(&str, &str)]) {
    for (key, value) in settings {
        git(&worktree.path, &["config", "--worktree", key, value]);
    }
}

fn server_that_asks_for_a_password() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    format!("http://user@{address}/")
}

async fn every_step_refuses(fixture: &Fixture, worktree: &TaskWorktree, expected: &str) {
    let task = worktree.task_id;
    let git = &fixture.git;
    let task_head = head(&worktree.path);
    let main = head(&fixture.repo);
    let next = child_commit(&fixture.repo, &main);
    let yes = DiscardUncommitted::Yes;
    let steps = [
        ("inspect", git.inspect(worktree).await.map(|_| ())),
        (
            "ignored files",
            git.has_ignored_files(&worktree.path).await.map(|_| ()),
        ),
        ("land", git.land(worktree).await.map(|_| ())),
        (
            "cloud work",
            git.apply_task_branch(worktree, &next, &[main])
                .await
                .map(|_| ()),
        ),
        (
            "move",
            git.move_unstarted_worktree(worktree, "main")
                .await
                .map(|_| ()),
        ),
        (
            "discard",
            git.discard_task(task, &task_head, yes).await.map(|_| ()),
        ),
    ];
    for (step, result) in steps {
        let error = result.map_or_else(|error| error.to_string(), |()| "accepted".to_owned());
        assert!(error.contains(expected), "{step}: {error}");
    }
    fixture.assert_quiet(expected);
    assert_eq!(head(&worktree.path), task_head);
    assert_eq!(read(&worktree.path, "sub/two.txt"), "two\n");
}

async fn task_with_own_settings(fixture: &Fixture) -> TaskWorktree {
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "ignored/own", "own", "exit 1");
    worktree
}

#[tokio::test]
async fn a_remote_named_by_a_task_starts_no_program() {
    let fixture = Fixture::new();
    let worktree = task_with_own_settings(&fixture).await;
    lose_an_object(&worktree);
    let own = format!("sh '{}'", slashes(&worktree.path.join("ignored/own")));
    configure_task(
        &worktree,
        &[
            ("remote.own.url", &slashes(&fixture.repo)),
            ("remote.own.promisor", "true"),
            ("remote.own.uploadpack", &own),
        ],
    );

    every_step_refuses(&fixture, &worktree, "remote.own.").await;
}

#[tokio::test]
async fn a_password_program_named_by_a_task_never_runs() {
    let fixture = Fixture::new();
    let worktree = task_with_own_settings(&fixture).await;
    lose_an_object(&worktree);
    let own = slashes(&worktree.path.join("ignored/own"));
    configure_task(
        &worktree,
        &[
            ("remote.own.url", &server_that_asks_for_a_password()),
            ("remote.own.promisor", "true"),
            ("core.askPass", &own),
        ],
    );

    every_step_refuses(&fixture, &worktree, "remote.own.").await;
}

fn origin_with_filter(fixture: &Fixture) -> String {
    let origin = fixture.temp.path().join("origin.git");
    git(
        fixture.temp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            &fixture.repo.to_string_lossy(),
            &origin.to_string_lossy(),
        ],
    );
    for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
        git(&origin, &["config", key, "true"]);
    }
    slashes(&origin)
}

fn use_partial_clone(fixture: &Fixture, origin: &str) {
    for (key, value) in [
        ("remote.origin.url", origin),
        ("remote.origin.promisor", "true"),
        ("remote.origin.partialclonefilter", "blob:none"),
        ("remote.origin.uploadpack", "sh ignored/pack"),
    ] {
        git(&fixture.repo, &["config", key, value]);
    }
    fixture.script(
        &fixture.repo,
        "ignored/pack",
        "project",
        "exec git-upload-pack \"$@\"",
    );
}

#[tokio::test]
async fn a_task_folder_never_contacts_the_projects_own_remote() {
    let fixture = Fixture::new();
    let origin = origin_with_filter(&fixture);
    let worktree = fixture.task().await;
    lose_an_object(&worktree);
    use_partial_clone(&fixture, &origin);
    fixture.script(&worktree.path, "ignored/pack", "crewmate", "exit 1");

    every_step_stops_without_data(&fixture, &worktree).await;
}

async fn every_step_stops_without_data(fixture: &Fixture, worktree: &TaskWorktree) {
    let looked = fixture.git.inspect(worktree).await;
    assert!(
        matches!(looked, Err(Error::GitDataMissing { .. })),
        "{looked:?}"
    );
    let discarded = fixture.git.discard(worktree, DiscardUncommitted::Yes).await;
    assert!(
        matches!(discarded, Err(Error::GitDataMissing { .. })),
        "{discarded:?}"
    );
    fixture.assert_quiet("missing data");
    assert_eq!(read(&worktree.path, "sub/two.txt"), "two\n");
}

#[tokio::test]
async fn a_partial_clone_fetches_what_a_task_needs_from_the_project_folder() {
    let fixture = Fixture::new();
    let origin = origin_with_filter(&fixture);
    let worktree = fixture.task().await;
    let other = fixture.temp.path().join("other");
    git(
        fixture.temp.path(),
        &["clone", "-q", &origin, &other.to_string_lossy()],
    );
    let main = head(&fixture.repo);
    let next = child_commit(&other, &main);
    let branch = format!("{next}:refs/heads/{}", worktree.branch);
    git(&other, &["push", "-q", "origin", &branch]);
    use_partial_clone(&fixture, &origin);
    fixture.script(&worktree.path, "ignored/pack", "crewmate", "exit 1");
    let fetched = fixture.git.fetch_task_branch(&worktree).await.unwrap();
    assert_eq!(fetched.as_deref(), Some(next.as_str()));
    let missing = [
        "rev-list",
        "--objects",
        "--missing=print",
        "--no-walk",
        &next,
    ];
    assert!(git(&fixture.repo, &missing).contains('?'));

    let review = fixture.git.create_review_checkout("review", &next).await;
    let review = review.unwrap();
    let material = fixture
        .git
        .review_material(&worktree.path, "main", &next, "review")
        .await
        .unwrap();
    fixture
        .git
        .apply_task_branch(&worktree, &next, &[])
        .await
        .unwrap();

    assert_eq!(read(&review, "cloud.txt"), "cloud\n");
    assert!(material.diff.contains("+cloud"));
    assert_eq!(read(&worktree.path, "cloud.txt"), "cloud\n");
    assert!(!fixture.ran().contains("crewmate"));
}

#[tokio::test]
async fn harmless_settings_of_a_task_folder_are_accepted() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    for (key, value) in [
        ("remote.mirror.url", "https://example.test/mirror.git"),
        ("http.proxy", "http://127.0.0.1:9"),
    ] {
        git(&fixture.repo, &["config", "--worktree", key, value]);
    }
    let worktree = fixture.task().await;
    write(&worktree.path, "work.txt", "work\n");
    commit(&worktree.path, "work");
    configure_task(
        &worktree,
        &[
            ("user.email", "crew@example.test"),
            ("commit.gpgSign", "false"),
            ("core.sparseCheckout", "false"),
        ],
    );
    let own = git(&worktree.path, &["config", "--worktree", "--list"]);
    assert!(own.contains("remote.mirror.url"), "{own}");

    fixture.use_every_call(&worktree).await;
}

#[tokio::test]
async fn a_remote_of_the_project_that_names_a_task_folder_is_not_used() {
    for (key, value) in [
        ("remote.origin.uploadpack", "sh '{}'"),
        ("remote.origin.url", "ext::sh {}"),
        ("url.{}.insteadOf", "file:"),
        ("core.askPass", "{}"),
        ("core.gitProxy", "{}"),
        ("core.sshCommand", "sh '{}'"),
        ("include.path", "{}"),
    ] {
        let fixture = Fixture::new();
        let origin = origin_with_filter(&fixture);
        let worktree = fixture.task().await;
        git(&fixture.repo, &["config", "remote.origin.url", &origin]);
        git(&fixture.repo, &["config", "protocol.ext.allow", "always"]);
        fixture.script(&worktree.path, "ignored/own", "own", "exit 1");
        if key == "include.path" {
            write(&worktree.path, "ignored/own", "[user]\n\tname = crew\n");
        }
        let own = slashes(&worktree.path.join("ignored/own"));
        let key = key.replace("{}", &own);
        git(&fixture.repo, &["config", &key, &value.replace("{}", &own)]);

        let fetched = fixture.git.fetch_task_branch(&worktree).await;

        assert!(
            matches!(&fetched, Err(Error::ProgramInTaskFolder { setting }) if setting.eq_ignore_ascii_case(&key)),
            "{key}: {fetched:?}"
        );
        fixture.assert_quiet(&key);
    }
}

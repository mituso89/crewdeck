use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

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
        ("push", git.push_task_branch(worktree, &task_head).await),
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
async fn a_missing_last_commit_is_reported_as_missing_data() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, "sub/two.txt", "one\n");
    let lost = commit(&worktree.path, "last");
    write(&worktree.path, "sub/two.txt", "two\n");
    let objects = fixture.repo.join(".git/objects");
    fs::remove_file(objects.join(&lost[..2]).join(&lost[2..])).unwrap();

    every_step_stops_without_data(&fixture, &worktree).await;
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

async fn commit_without_its_files(fixture: &Fixture) -> (TaskWorktree, String) {
    let origin = origin_with_filter(fixture);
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
    use_partial_clone(fixture, &origin);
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
    (worktree, next)
}

#[tokio::test]
async fn a_partial_clone_fetches_what_a_task_needs_from_the_project_folder() {
    let fixture = Fixture::new();
    let (worktree, next) = commit_without_its_files(&fixture).await;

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
async fn landing_into_another_checkout_fetches_missing_files_from_the_project_folder() {
    let fixture = Fixture::new();
    let (worktree, next) = commit_without_its_files(&fixture).await;
    let checkout = fixture.temp.path().join("another checkout");
    let path = checkout.to_string_lossy().into_owned();
    git(&fixture.repo, &["switch", "-q", "-c", "elsewhere"]);
    git(&fixture.repo, &["worktree", "add", "-q", &path, "main"]);
    fixture.script(&checkout, "ignored/pack", "other checkout", "exit 1");
    git(&worktree.path, &["update-ref", "HEAD", &next]);
    fixture.ran();

    fixture.git.land(&worktree).await.unwrap();

    assert_eq!(fixture.ran(), "project\n");
    assert_eq!(head(&checkout), next);
    assert_eq!(read(&checkout, "cloud.txt"), "cloud\n");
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
    for (key, value) in [
        ("filter.lfs.required", "true"),
        ("gpg.format", "ssh"),
        ("rerere.enabled", "true"),
        ("pull.ff", "only"),
        ("merge.renames", "true"),
        ("diff.colorMoved", "zebra"),
    ] {
        configure_task(&worktree, &[(key, value)]);
    }
    let own = git(&worktree.path, &["config", "--worktree", "--list"]);
    assert!(own.contains("remote.mirror.url"), "{own}");

    fixture.use_every_call(&worktree).await;
}

#[tokio::test]
async fn fetching_missing_files_may_take_longer_than_a_minute_but_not_forever() {
    let fixture = Fixture::new();
    let (_, next) = commit_without_its_files(&fixture).await;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("git://{}/r.git", listener.local_addr().unwrap());
    git(&fixture.repo, &["config", "remote.origin.url", &silent]);
    let accepted = tokio::task::spawn_blocking(move || listener.accept());
    let mut review = std::pin::pin!(fixture.git.create_review_checkout("review", &next));
    let connection = tokio::select! {
        ended = &mut review => Err(ended),
        connection = accepted => Ok(connection),
    };
    let _connection = connection.unwrap().unwrap().unwrap();

    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(29)).await;
    tokio::time::resume();
    let early = tokio::time::timeout(Duration::from_millis(300), &mut review).await;
    assert!(early.is_err(), "{early:?}");
    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(2)).await;
    tokio::time::resume();
    let error = review.await.unwrap_err();

    assert!(
        matches!(error, Error::MissingFilesTimeout { minutes: 30 }),
        "{error}"
    );
    assert!(!fixture.git.worktrees().join("reviews/review").exists());
}

#[cfg(unix)]
async fn hanging_fetch(
    fixture: &Fixture,
    fetch: &mut (impl Future<Output = Result<std::path::PathBuf, Error>> + Unpin),
) -> String {
    let started = fixture.temp.path().join("started");
    let pack = format!("echo $$ > '{}'; exec sleep 600", started.display());
    fixture.script(&fixture.repo, "ignored/pack", "project", &pack);
    tokio::select! {
        ended = fetch => panic!("{ended:?}"),
        pid = written_pid(&started) => pid,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_dropped_fetch_of_missing_files_ends_every_program_it_started() {
    let fixture = Fixture::new();
    let (_, next) = commit_without_its_files(&fixture).await;
    let mut fetch = Box::pin(fixture.git.create_review_checkout("review", &next));
    let pid = hanging_fetch(&fixture, &mut fetch).await;

    drop(fetch);

    ends(&pid).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_fetch_of_missing_files_that_takes_too_long_ends_every_program_it_started() {
    let fixture = Fixture::new();
    let (_, next) = commit_without_its_files(&fixture).await;
    let mut fetch = Box::pin(fixture.git.create_review_checkout("review", &next));
    let pid = hanging_fetch(&fixture, &mut fetch).await;

    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(31)).await;
    tokio::time::resume();
    let error = fetch.await.unwrap_err();

    assert!(
        matches!(error, Error::MissingFilesTimeout { .. }),
        "{error}"
    );
    ends(&pid).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_stopped_fetch_of_missing_files_ends_only_in_its_own_data_folder() {
    let fixture = Fixture::new();
    let (_, next) = commit_without_its_files(&fixture).await;
    let mut fetch = Box::pin(fixture.git.create_review_checkout("review", &next));
    let pid = hanging_fetch(&fixture, &mut fetch).await;

    crewdeck_git::end_fetching_missing_files(&fixture.temp.path().join("other")).await;
    let early = tokio::time::timeout(Duration::from_millis(200), &mut fetch).await;
    assert!(early.is_err(), "{early:?}");
    crewdeck_git::stop_fetching_missing_files(fixture.git.worktrees());
    let error = fetch.await.unwrap_err();

    assert!(matches!(error, Error::MissingFilesStopped), "{error}");
    ends(&pid).await;
}

async fn refusal(fixture: &Fixture, worktree: &TaskWorktree) -> String {
    let looked = fixture.git.inspect(worktree).await;
    looked.map_or_else(|error| error.to_string(), |_| "accepted".to_owned())
}

#[tokio::test]
async fn the_shown_command_removes_the_setting_and_holds_no_unusual_name() {
    let fixture = Fixture::new();
    let worktree = task_with_own_settings(&fixture).await;
    configure_task(&worktree, &[("remote.my-own.url", "/nowhere")]);

    let message = refusal(&fixture, &worktree).await;
    let command = message.split('`').find(|part| part.starts_with("git -C "));
    let command = command.unwrap().replace('"', "");
    let folder = worktree.path.to_string_lossy();
    let rest = command
        .strip_prefix("git -C ")
        .and_then(|command| command.strip_prefix(&*folder))
        .unwrap();
    let mut args = vec!["-C", &*folder];
    args.extend(rest.split_whitespace());
    git(&fixture.repo, &args);
    fixture.git.inspect(&worktree).await.unwrap();

    configure_task(&worktree, &[("remote.a b;c.url", "/nowhere")]);
    let message = refusal(&fixture, &worktree).await;
    assert!(
        message.contains("`remote.<...>.url`") && message.contains("config.worktree"),
        "{message}"
    );
    assert!(
        !message.contains("git -C") && !message.contains("a b;c"),
        "{message}"
    );
}

#[tokio::test]
async fn a_setting_from_an_included_file_is_refused_with_the_name_of_that_file() {
    let fixture = Fixture::new();
    let worktree = task_with_own_settings(&fixture).await;
    let shared = fixture.temp.path().join("shared-settings");
    fs::write(&shared, "[remote \"own\"]\n\turl = /nowhere\n").unwrap();
    configure_task(&worktree, &[("include.path", &slashes(&shared))]);

    let message = refusal(&fixture, &worktree).await;

    assert!(message.contains("`remote.own.url`"), "{message}");
    assert!(message.contains("shared-settings"), "{message}");
    assert!(!message.contains("--unset-all"), "{message}");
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

        let task_head = head(&worktree.path);
        let started = fixture
            .git
            .change_start_on_origin("main", &task_head, true)
            .await
            .map(|_| ());
        let pushed = fixture.git.push_task_branch(&worktree, &task_head).await;
        for result in [started, pushed] {
            assert!(
                matches!(&result, Err(Error::ProgramInTaskFolder { setting }) if setting.eq_ignore_ascii_case(&key)),
                "{key}: {result:?}"
            );
        }
        fixture.assert_quiet(&key);
    }
}

#[tokio::test]
async fn a_push_uses_the_project_folders_own_hook() {
    let fixture = Fixture::new();
    git(&fixture.repo, &["config", "core.hooksPath", "tools/hooks"]);
    fixture.script(&fixture.repo, "tools/hooks/pre-push", "project", "");
    commit(&fixture.repo, "own hook");
    let worktree = fixture.task().await;
    fixture.script(&worktree.path, "tools/hooks/pre-push", "crewmate", "");
    let task_head = commit(&worktree.path, "work");
    let origin = fixture.add_origin();

    fixture
        .git
        .push_task_branch(&worktree, &task_head)
        .await
        .unwrap();

    assert_eq!(fixture.ran(), "project\n");
    assert_eq!(git(&origin, &["rev-parse", &worktree.branch]), task_head);
}

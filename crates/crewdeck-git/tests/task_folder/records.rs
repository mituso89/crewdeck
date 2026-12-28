use std::path::PathBuf;
use std::time::{Duration, Instant};

use crewdeck_git::{DiscardUncommitted, Error};

use crate::support::*;

#[tokio::test]
async fn git_records_that_a_task_can_write_start_no_program() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let worktree = fixture.task().await;
    let records = git(&worktree.path, &["rev-parse", "--absolute-git-dir"]);
    let records = PathBuf::from(records);
    for hook in [
        "post-checkout",
        "post-index-change",
        "reference-transaction",
    ] {
        fixture.script(&records, &format!("hooks/{hook}"), hook, "true");
    }
    fixture.script(&worktree.path, "ignored/own", "own", "cat");
    let own = worktree.path.join("ignored/own");
    let own = own.to_string_lossy().replace('\\', "/");
    let hooks = records.join("hooks").to_string_lossy().replace('\\', "/");
    let settings = format!(
        "[core]\n\thooksPath = \"{hooks}\"\n\tfsmonitor = \"{own}\"\n\tsshCommand = \"{own}\"\n[filter \"f\"]\n\tclean = \"{own}\"\n[credential]\n\thelper = \"{own}\"\n"
    );
    write(&records, "config", &settings);
    write(&records, "config.worktree", &settings);
    write(&records, "info/attributes", "*.txt filter=f\n");
    write(&records, "modules/nested/config", &settings);
    write(&worktree.path, "work.txt", "work\n");

    fixture.use_every_call(&worktree).await;
}

#[tokio::test]
async fn a_task_branch_that_stands_for_another_branch_never_changes_that_branch() {
    for uncommitted in [DiscardUncommitted::No, DiscardUncommitted::Yes] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let start = head(&fixture.repo);
        let branch = format!("refs/heads/{}", worktree.local_branch());
        git(&fixture.repo, &["symbolic-ref", &branch, "refs/heads/main"]);

        let discarded = fixture
            .git
            .discard_task(worktree.task_id, &start, uncommitted)
            .await;

        assert!(matches!(discarded, Err(Error::NotOwned { .. })));
        let main = git(&fixture.repo, &["rev-parse", "refs/heads/main"]);
        assert_eq!(main, start);
        assert!(worktree.path.is_dir());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_file_that_is_a_pipe_does_not_block_crewdeck() {
    for name in ["gitdir", "commondir"] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let records = git(&worktree.path, &["rev-parse", "--absolute-git-dir"]);
        let pipe = PathBuf::from(records).join(name);
        std::fs::remove_file(&pipe).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        let git = fixture.git.clone();
        let (send, receive) = std::sync::mpsc::channel();

        let looking = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            send.send(runtime.block_on(git.inspect(&worktree))).unwrap();
        });
        let looked = receive.recv_timeout(Duration::from_secs(10));
        if looked.is_err() {
            std::fs::write(&pipe, "").unwrap();
        }
        looking.join().unwrap();

        let looked = looked.expect("crewdeck waited for the pipe");
        assert!(
            matches!(looked, Err(Error::GitLinkReplaced { .. })),
            "{name}: {looked:?}"
        );
    }
}

#[tokio::test]
async fn many_own_programs_in_a_task_folder_are_refused_and_a_few_are_not() {
    let fixture = Fixture::new();
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let worktree = fixture.task().await;
    let records = git(&worktree.path, &["rev-parse", "--absolute-git-dir"]);
    let records = PathBuf::from(records);
    let filters = |count: usize| {
        (0..count)
            .map(|filter| format!("[filter \"f{filter}\"]\n\tclean =\n"))
            .collect::<String>()
    };

    write(&records, "config.worktree", &filters(200));
    fixture.git.inspect(&worktree).await.unwrap();

    write(&records, "config.worktree", &filters(20_000));
    let looked = tokio::time::timeout(Duration::from_mins(1), fixture.git.inspect(&worktree)).await;
    let refused = looked.expect("an answer in time").unwrap_err();
    assert!(
        matches!(refused, Error::TaskSettingRefused { .. }),
        "{refused}"
    );
}

#[tokio::test]
async fn a_very_long_folder_link_is_refused_in_time() {
    let link = format!("/{}", "a/".repeat(1_000_000));
    for file in ["gitdir", "commondir"] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let records = git(&worktree.path, &["rev-parse", "--absolute-git-dir"]);
        write(&PathBuf::from(records), file, &link);

        let start = Instant::now();
        let refused = fixture.git.inspect(&worktree).await.unwrap_err();

        assert!(
            matches!(refused, Error::GitLinkReplaced { .. }),
            "{refused}"
        );
        assert!(start.elapsed() < Duration::from_mins(1), "{file}");
    }
}

#[tokio::test]
async fn a_task_folder_opens_while_the_settings_are_locked_unless_a_creation_note_is_left() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let key = format!("crewdeck.task-{}.creating", worktree.task_id);
    let lock = fixture.repo.join(".git/config.lock");

    std::fs::write(&lock, "").expect("lock the settings");
    let without_note = fixture.git.open_worktree(worktree.task_id).await;
    std::fs::remove_file(&lock).expect("unlock the settings");
    assert_eq!(without_note.expect("open the folder").path, worktree.path);

    git(&fixture.repo, &["config", &key, "left"]);
    std::fs::write(&lock, "").expect("lock the settings");
    let with_note = fixture.git.open_worktree(worktree.task_id).await;
    std::fs::remove_file(&lock).expect("unlock the settings");
    let refusal = with_note
        .expect_err("the note cannot be removed")
        .to_string();
    assert!(refusal.contains("could not lock config file"), "{refusal}");
    assert_eq!(git(&fixture.repo, &["config", "--get", &key]), "left");

    fixture
        .git
        .open_worktree(worktree.task_id)
        .await
        .expect("open the folder");
    let note = git_output(&fixture.repo, &["config", "--get", &key]);
    assert_eq!(note.status.code(), Some(1));
}

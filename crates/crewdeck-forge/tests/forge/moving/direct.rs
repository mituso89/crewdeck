use crewdeck_forge::DirectLook;
use crewdeck_types::{DeviceId, MoveTarget};

use super::*;

const POINTER: &str = "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n";
const LAB: &str = "https://git.example.test/team/demo.git";

fn mac_mini() -> MoveTarget {
    MoveTarget {
        window: DeviceId::new(),
        computer_id: None,
        name: "mac-mini".to_owned(),
    }
}

impl Fixture {
    async fn looked(&self, task: TaskId) -> (MovePreview, String) {
        match self.forge.look_at_direct_move(task).await.unwrap() {
            DirectLook::Ready { preview, fork } => (*preview, fork),
            DirectLook::OnItsWay(start) => panic!("on its way: {start:?}"),
        }
    }

    async fn pack(&self, task: TaskId) -> (String, PathBuf) {
        let (preview, _) = self.looked(task).await;
        let step = self
            .forge
            .lock_for_direct_move(task, mac_mini())
            .await
            .unwrap();
        let MoveStep::Locked { found } = step else {
            panic!("not locked: {step:?}");
        };
        let changed = self
            .forge
            .recheck_direct_move(task, &found, &preview.version)
            .await
            .unwrap();
        assert_eq!(changed, None);
        let file = self.state_path.with_file_name("parcel");
        let commit = self.forge.pack_direct_move(task, &file).await.unwrap();
        (commit, file)
    }

    fn crewdeck_refs(repo: &Path, folder: &str) -> Vec<String> {
        git(
            repo,
            &argv![
                "for-each-ref",
                "--format=%(refname)",
                format!("refs/crewdeck/{folder}")
            ],
        )
        .lines()
        .map(str::to_owned)
        .collect()
    }

    fn bundle(&self, id: TaskId, commit: &str) -> PathBuf {
        let reference = format!("refs/crewdeck/carried/{id}");
        let file = self.state_path.with_file_name("forged");
        git(&self.repo, &argv!["update-ref", reference.clone(), commit]);
        git(
            &self.repo,
            &argv![
                "bundle",
                "create",
                "-q",
                file.clone(),
                reference.clone(),
                "^main"
            ],
        );
        git(&self.repo, &argv!["update-ref", "-d", reference]);
        file
    }
}

#[tokio::test]
async fn a_task_moves_to_a_computer_without_any_code_host() {
    let fixture = Fixture::new();
    let (task, worktree, head) = fixture.moving_task().await;
    write_file(&worktree.path, "draft.txt", "half done\n");
    let there = Computer::new(&fixture, "there").await;
    for repo in [&fixture.repo, &there.repo] {
        git(repo, &argv!["remote", "set-url", "origin", LAB]);
        let instead = format!("url.{}.insteadOf", fixture.remote.display());
        git(repo, &argv!["config", "--add", instead, LAB]);
    }
    assert!(fixture.refusal(task.id).await.contains("github.com"));

    let (preview, fork) = fixture.looked(task.id).await;
    assert_eq!(preview.github, None);
    assert!(preview.unfinished);
    let places = there
        .forge
        .places_for_move(&preview.base, &fork)
        .await
        .unwrap();
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].project_id, there.project.id);
    assert_eq!(places[0].problem, None);

    let (commit, file) = fixture.pack(task.id).await;
    assert!(fixture.is_moving(task.id));
    let (opened, key) = there
        .forge
        .open_direct_move(there.project.id, task.id, &commit, &file)
        .await
        .unwrap();
    let closed = fixture
        .forge
        .close_direct_move(task.id, &commit, &key)
        .await
        .unwrap();

    assert_eq!(closed.state, TaskState::Done);
    assert_ne!(opened.id, task.id);
    assert_eq!(key, "DE-1");
    let work = there.start_work(opened.id).await;
    assert_eq!(git(&work.path, &argv!["rev-parse", "HEAD^"]), head);
    assert_eq!(
        fs::read_to_string(work.path.join("draft.txt")).unwrap(),
        "half done\n"
    );
    assert!(!worktree.path.exists());
    assert_eq!(fixture.moved_refs(), Vec::<String>::new());
    assert_eq!(fixture.pushed_branches(), ["refs/heads/main"]);
    for repo in [&fixture.repo, &there.repo] {
        assert_eq!(
            Fixture::crewdeck_refs(repo, "carried"),
            Vec::<String>::new()
        );
    }
    let record = fixture
        .store
        .reader()
        .unwrap()
        .task_record(task.id)
        .unwrap()
        .unwrap();
    assert!(record.events.iter().any(|event| matches!(
        &event.kind,
        TaskEventKind::MovedAway { computer: Some(name), repo, .. }
            if name == "mac-mini" && repo == LAB
    )));
    let receipt = &record.cards.last().unwrap().body_html;
    assert!(
        receipt.contains("goes on at mac-mini, where it is DE-1"),
        "{receipt}"
    );

    let (again, _) = there
        .forge
        .open_direct_move(there.project.id, task.id, &commit, &file)
        .await
        .unwrap();
    assert_eq!(again.id, opened.id);
    assert_eq!(there.tasks().len(), 1);
    let (settled, _) = there
        .forge
        .opened_direct_move(task.id, &commit)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settled.id, opened.id);
    let closed_again = fixture
        .forge
        .close_direct_move(task.id, &commit, &key)
        .await
        .unwrap();
    assert_eq!(closed_again.id, task.id);
}

#[tokio::test]
async fn work_that_changed_after_the_look_is_not_packed_and_the_task_stays_open() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let (seen, _) = fixture.looked(task.id).await;
    write_file(&worktree.path, "late.txt", "late\n");
    let step = fixture
        .forge
        .lock_for_direct_move(task.id, mac_mini())
        .await
        .unwrap();
    let MoveStep::Locked { found } = step else {
        panic!("not locked: {step:?}");
    };

    let changed = fixture
        .forge
        .recheck_direct_move(task.id, &found, &seen.version)
        .await
        .unwrap()
        .unwrap()
        .0;

    assert!(changed.files.contains(&"late.txt".to_owned()));
    assert!(!fixture.is_moving(task.id));
}

#[tokio::test]
async fn work_with_a_secret_is_never_packed() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    write_file(&worktree.path, "config.txt", &format!("{TOKEN}\n"));

    for error in [
        fixture.forge.look_at_direct_move(task.id).await.err(),
        fixture
            .forge
            .lock_for_direct_move(task.id, mac_mini())
            .await
            .err(),
    ] {
        let message = error.unwrap().to_string();
        assert!(
            message.contains("never sends secrets") && message.contains("config.txt"),
            "{message}"
        );
    }
    assert!(!fixture.is_moving(task.id));
}

impl Fixture {
    async fn lfs_refusals(&self, task: TaskId) -> [String; 2] {
        let looked = self.forge.look_at_direct_move(task).await;
        let locked = self.forge.lock_for_direct_move(task, mac_mini()).await;
        assert!(!self.is_moving(task));
        [
            looked.unwrap_err().to_string(),
            locked.unwrap_err().to_string(),
        ]
    }
}

fn commit_all(folder: &Path, message: &str) {
    git(folder, &argv!["add", "."]);
    git(folder, &argv!["commit", "-q", "-m", message]);
}

#[tokio::test]
async fn git_lfs_files_that_are_not_on_origin_stop_a_direct_move_only() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    write_file(&worktree.path, "art/old logo.bin", POINTER);
    commit_all(&worktree.path, "add a logo");
    fs::remove_file(worktree.path.join("art/old logo.bin")).unwrap();
    commit_all(&worktree.path, "remove the logo");
    write_file(
        &worktree.path,
        "draft.bin",
        &POINTER.replace("4d7a", "0000"),
    );

    for message in fixture.lfs_refusals(task.id).await {
        for part in [
            "art/old logo.bin, draft.bin",
            "through GitHub",
            "push the branch",
        ] {
            assert!(message.contains(part), "{part}: {message}");
        }
    }
    fixture.ready(task.id).await;
}

#[tokio::test]
async fn git_lfs_files_that_origin_has_do_not_stop_a_direct_move() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "base.bin", POINTER);
    commit_all(&fixture.repo, "a file that origin has");
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let (task, worktree, _) = fixture.moving_task().await;
    write_file(
        &worktree.path,
        "notes.md",
        &format!("It looks so:\n{POINTER}"),
    );
    fixture.looked(task.id).await;

    write_file(&worktree.path, "base.bin", &POINTER.replace("4d7a", "0000"));
    for message in fixture.lfs_refusals(task.id).await {
        assert!(message.contains("behind: base.bin."), "{message}");
    }

    commit_all(&worktree.path, "change the file");
    fixture.lfs_refusals(task.id).await;
    git(&worktree.path, &argv!["push", "-q", "origin", "HEAD"]);
    fixture.pack(task.id).await;
}

#[tokio::test]
async fn a_git_lfs_file_that_appears_after_the_lock_opens_the_task_again() {
    let fixture = Fixture::new();
    let (task, worktree, _) = fixture.moving_task().await;
    let (seen, _) = fixture.looked(task.id).await;
    let step = fixture
        .forge
        .lock_for_direct_move(task.id, mac_mini())
        .await
        .unwrap();
    let MoveStep::Locked { found } = step else {
        panic!("not locked: {step:?}");
    };
    write_file(&worktree.path, "late.bin", POINTER);

    let refused = fixture
        .forge
        .recheck_direct_move(task.id, &found, &seen.version)
        .await;

    let message = refused.unwrap_err().to_string();
    assert!(message.contains("late.bin"), "{message}");
    assert!(!fixture.is_moving(task.id));
}

#[tokio::test]
async fn no_computer_sends_or_opens_a_task_while_its_own_work_may_be_taken_over() {
    let fixture = Fixture::new();
    let guard = Arc::new(HeldBack::default());
    let hold = |held| guard.0.store(held, std::sync::atomic::Ordering::SeqCst);
    let held: Arc<dyn ExitGuard> = Arc::<HeldBack>::clone(&guard);
    fixture.store.guard_exit(held);
    let (task, _, _) = fixture.moving_task().await;
    let (preview, fork) = fixture.looked(task.id).await;

    hold(true);
    let locked = fixture.forge.lock_for_direct_move(task.id, mac_mini());
    let stays = locked.await.unwrap_err().to_string();
    assert!(stays.contains("not heard yet"), "{stays}");
    assert!(!fixture.is_moving(task.id));

    hold(false);
    let locked = fixture.forge.lock_for_direct_move(task.id, mac_mini());
    locked.await.unwrap();
    hold(true);
    let file = fixture.state_path.with_file_name("parcel");
    let stays = fixture.forge.pack_direct_move(task.id, &file).await;
    assert!(matches!(stays, Err(Error::StaysHere(_))), "{stays:?}");
    assert!(!file.exists());

    hold(false);
    let commit = fixture
        .forge
        .pack_direct_move(task.id, &file)
        .await
        .unwrap();
    hold(true);
    let places = fixture.forge.places_for_move(&preview.base, &fork).await;
    let opened = fixture
        .forge
        .open_direct_move(task.project_id, task.id, &commit, &file)
        .await;
    for stays in [places.map(drop), opened.map(drop)] {
        let stays = stays.unwrap_err().to_string();
        assert!(
            stays.contains("no task can be opened on that computer now"),
            "{stays}"
        );
    }
    let opened = fixture.forge.opened_direct_move(task.id, &commit).await;
    assert_eq!(opened.unwrap(), None);
}

#[tokio::test]
async fn a_project_without_an_origin_cannot_send_a_task() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    git(&fixture.repo, &argv!["remote", "remove", "origin"]);

    let refused = fixture.forge.look_at_direct_move(task.id).await;

    let message = refused.unwrap_err().to_string();
    assert!(message.contains("has no origin remote"), "{message}");
}

#[tokio::test]
async fn one_way_waits_until_a_move_on_the_other_way_is_settled() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let (commit, _) = fixture.pack(task.id).await;

    let github = fixture.forge.move_view(task.id).await.unwrap_err();
    assert!(
        github.to_string().contains("on its way to mac-mini"),
        "{github}"
    );
    let twice = fixture
        .forge
        .lock_for_direct_move(task.id, mac_mini())
        .await;
    assert!(twice.unwrap_err().to_string().contains("already"));
    let look = fixture.forge.look_at_direct_move(task.id).await.unwrap();
    assert!(matches!(&look, DirectLook::OnItsWay(start) if start.commit == commit));
    let other = fixture
        .forge
        .close_direct_move(task.id, &"d".repeat(40), "DE-9")
        .await;
    assert!(matches!(other, Err(Error::MoveChanged)), "{other:?}");

    fixture
        .forge
        .keep_direct_move(task.id, "you kept it here")
        .await
        .unwrap();

    assert!(!fixture.is_moving(task.id));
    let late = fixture
        .forge
        .close_direct_move(task.id, &commit, "DE-9")
        .await;
    assert!(matches!(late, Err(Error::MoveChanged)), "{late:?}");
    fixture.ready(task.id).await;
}

#[tokio::test]
async fn a_move_through_github_is_not_ended_by_keeping_the_task() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    fixture.forge.lock_for_move(task.id, true).await.unwrap();

    fixture
        .forge
        .keep_direct_move(task.id, "you kept it here")
        .await
        .unwrap();

    assert!(fixture.is_moving(task.id));
}

#[tokio::test]
async fn a_computer_finds_the_project_that_has_the_commits_and_says_when_it_is_behind() {
    let fixture = Fixture::new();
    let there = Computer::new(&fixture, "there").await;
    let other = there.repo.with_file_name("other");
    git(
        &fixture.repo,
        &argv!["init", "-q", "-b", "main", other.clone()],
    );
    there
        .store
        .writer()
        .create_project("other", other.to_string_lossy().into_owned())
        .await
        .unwrap();
    write_file(&fixture.repo, "newer.txt", "newer\n");
    git(&fixture.repo, &argv!["add", "."]);
    git(&fixture.repo, &argv!["commit", "-q", "-m", "newer"]);
    let newer = git(&fixture.repo, &argv!["rev-parse", "main"]);
    let places = async || there.forge.places_for_move("main", &newer).await.unwrap();

    assert_eq!(places().await, []);

    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
    let found = places().await;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "demo");
    let problem = found[0].problem.as_deref().unwrap();
    assert!(problem.contains("pull `main` here first"), "{problem}");

    git(&there.repo, &argv!["pull", "-q", "origin", "main"]);
    assert_eq!(places().await[0].problem, None);

    let odd = there.forge.places_for_move("main", "--all").await.unwrap();
    assert_eq!(odd, []);
}

#[tokio::test]
async fn a_package_that_does_not_fit_opens_nothing() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.moving_task().await;
    let (commit, file) = fixture.pack(task.id).await;
    let there = Computer::new(&fixture, "there").await;
    let id = TaskId::new();
    let main = git(&fixture.repo, &argv!["rev-parse", "main"]);
    let loose = fixture.commit_files(&[("a.txt", "a")], &[]);
    let forged = |fork: &str, head: &str, extra: &[(&str, &str)]| {
        let details = json!({
            "format": 1, "key": "DE-1", "title": "Fix", "brief": "brief", "report": null,
            "answers": [], "base": "main", "fork": fork, "head": head,
            "tree": "c".repeat(40), "repo": "x", "files": [],
        })
        .to_string();
        let mut files = vec![("task.json", details.as_str())];
        files.extend(extra);
        fixture.commit_files(&files, &[&head.replace("HEAD", &main)])
    };
    let damaged = fixture.state_path.with_file_name("damaged");
    fs::write(&damaged, "not a bundle").unwrap();
    let bundled = |commit: &str| (commit.to_owned(), fixture.bundle(id, commit));

    let mut tries = vec![
        ("another task", id, (commit.clone(), file.clone())),
        ("not a bundle", task.id, (commit.clone(), damaged)),
        ("another commit", task.id, ("d".repeat(40), file.clone())),
        ("no commit", task.id, ("--all".to_owned(), file)),
    ];
    for (name, forged) in [
        ("an unknown start", forged(&loose, &main, &[])),
        ("a strange file", forged(&main, &main, &[("x.sh", "x")])),
        ("nothing in it", loose.clone()),
    ] {
        tries.push((name, id, bundled(&forged)));
        let (_, from) = &mut tries.last_mut().unwrap().2;
        let own = from.with_file_name(name.replace(' ', "-"));
        fs::rename(&*from, &own).unwrap();
        *from = own;
    }
    for (name, id, (commit, file)) in tries {
        let refused = there
            .forge
            .open_direct_move(there.project.id, id, &commit, &file)
            .await;
        let message = refused.unwrap_err().to_string();
        assert!(
            message.contains("the moved task cannot be read")
                || name == "an unknown start" && message.contains("pull `main` here first"),
            "{name}: {message}"
        );
        assert_eq!(there.tasks(), [], "{name}");
        for folder in ["carried", "kept"] {
            let left = Fixture::crewdeck_refs(&there.repo, folder);
            assert_eq!(left, Vec::<String>::new(), "{name}");
        }
    }
}

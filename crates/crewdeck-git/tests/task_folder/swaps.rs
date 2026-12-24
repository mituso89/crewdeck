use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Error, TaskWorktree};
use tokio::runtime::Handle;

use crate::support::*;

const HOOKS: [&str; 4] = [
    "post-checkout",
    "post-index-change",
    "post-merge",
    "reference-transaction",
];

struct Landing {
    fixture: Fixture,
    worktree: TaskWorktree,
    checkout: PathBuf,
    start: String,
}

async fn landing(inside_a_task_folder: bool) -> Landing {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, "new.txt", "new\n");
    commit(&worktree.path, "new file");
    let checkout = if inside_a_task_folder {
        fixture.task().await.path.join("ignored/checkout")
    } else {
        fixture.temp.path().join("checkout")
    };
    let path = checkout.to_string_lossy().into_owned();
    git(&fixture.repo, &["switch", "-q", "-c", "elsewhere"]);
    git(&fixture.repo, &["worktree", "add", "-q", &path, "main"]);
    let start = head(&fixture.repo);
    Landing {
        fixture,
        worktree,
        checkout,
        start,
    }
}

impl Landing {
    fn assert_nothing_changed(&self, case: &str) {
        assert!(!self.fixture.ran().contains("foreign"), "{case}");
        for branch in ["main", "elsewhere"] {
            let now = quiet_git(&self.fixture.repo, &["rev-parse", branch]);
            assert_eq!(now, self.start, "{case}: {branch}");
        }
        let repo = &self.fixture.repo;
        let changed = quiet_git(repo, &["status", "--porcelain", "--untracked-files=no"]);
        assert_eq!(changed, "", "{case}");
        assert!(!repo.join("new.txt").exists(), "{case}");
        assert_eq!(read(&self.worktree.path, "new.txt"), "new\n", "{case}");
    }
}

fn foreign_repository(fixture: &Fixture) -> PathBuf {
    let foreign = fixture.temp.path().join("foreign");
    fs::create_dir(&foreign).unwrap();
    git(&foreign, &["init", "-q", "-b", "main"]);
    for (key, value) in [("user.name", "x"), ("user.email", "x@example.test")] {
        git(&foreign, &["config", key, value]);
    }
    write(&foreign, "work.txt", "start\n");
    commit(&foreign, "foreign");
    fixture.script(&foreign, ".git/own", "foreign", "cat");
    let own = foreign.join(".git/own").to_string_lossy().into_owned();
    git(&foreign, &["config", "core.fsmonitor", &own]);
    quiet_git(
        &foreign,
        &["config", "filter.own.clean", &format!("'{own}'")],
    );
    write(&foreign, ".git/info/attributes", "* filter=own\n");
    for hook in HOOKS {
        fixture.script(&foreign, &format!(".git/hooks/{hook}"), "foreign", "true");
    }
    foreign
}

fn swap_command(place: &Path, target: &Path) -> String {
    let away = place.with_file_name("moved away");
    format!(
        "[ -e '{0}' ] || {{ mv '{1}' '{0}' && ln -s \"{2}\" '{1}'; }}",
        away.display(),
        place.display(),
        target.display()
    )
}

#[tokio::test]
async fn landing_stops_when_the_recorded_checkout_leads_somewhere_else() {
    for inside_a_task_folder in [false, true] {
        for case in ["folder", "link file", "copied link file"] {
            let landing = landing(inside_a_task_folder).await;
            let Landing {
                fixture, checkout, ..
            } = &landing;
            let git_dir = fixture.repo.join(".git");
            if case == "folder" {
                fs::remove_dir_all(checkout).unwrap();
                symlink(&fixture.repo, checkout).unwrap();
            } else {
                let link = checkout.join(".git");
                fs::remove_file(&link).unwrap();
                if case == "link file" {
                    symlink(&git_dir, link).unwrap();
                } else {
                    fs::write(link, format!("gitdir: {}\n", git_dir.display())).unwrap();
                }
            }

            let landed = fixture.git.land(&landing.worktree).await;

            assert!(
                matches!(&landed, Err(Error::CheckoutLinkReplaced { path }) if path == checkout),
                "{case}: {landed:?}"
            );
            landing.assert_nothing_changed(case);

            if case == "folder" {
                fs::remove_file(checkout).unwrap();
                git(&fixture.repo, &["worktree", "prune"]);
            } else {
                fs::remove_file(checkout.join(".git")).unwrap();
                git(&fixture.repo, &["worktree", "repair"]);
            }
            fixture.git.land(&landing.worktree).await.unwrap();
            let main = git(&fixture.repo, &["rev-parse", "main"]);
            assert_eq!(main, head(&landing.worktree.path), "{case}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_that_is_replaced_during_the_landing_is_not_used() {
    for round in 0..12 {
        let landing = landing(round % 4 == 3).await;
        let Landing {
            fixture, checkout, ..
        } = &landing;
        let foreign = foreign_repository(fixture);
        let (place, targets) = if round % 2 == 0 {
            fs::rename(checkout, checkout.with_file_name("moved")).unwrap();
            (checkout.clone(), [foreign, fixture.repo.clone()])
        } else {
            let link = checkout.join(".git");
            fs::remove_file(&link).unwrap();
            (link, [foreign.join(".git"), fixture.repo.join(".git")])
        };
        symlink(&targets[1], &place).unwrap();
        fixture.ran();
        let stop = AtomicBool::new(false);

        std::thread::scope(|scope| {
            scope.spawn(|| {
                let next = place.with_file_name("next");
                for target in targets.iter().cycle() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    symlink(target, &next).unwrap();
                    fs::rename(&next, &place).unwrap();
                    std::thread::sleep(Duration::from_micros(500 + round * 300));
                }
            });
            let landed = tokio::task::block_in_place(|| {
                Handle::current().block_on(fixture.git.land(&landing.worktree))
            });
            stop.store(true, Ordering::SeqCst);
            assert!(landed.is_err(), "round {round}");
        });

        landing.assert_nothing_changed(&format!("round {round}"));
    }
}

#[tokio::test]
async fn a_task_folder_that_is_replaced_during_a_discard_is_not_used() {
    for case in ["foreign link file", "another task folder"] {
        let fixture = Fixture::new();
        let worktree = fixture.task().await;
        let other = fixture.task().await;
        write(&other.path, "work.txt", "other work\n");
        let foreign = foreign_repository(&fixture);
        let start = head(&worktree.path);
        rewrite_later(&worktree.path, "work.txt");
        let swap = if case == "another task folder" {
            swap_command(&worktree.path, &other.path)
        } else {
            swap_command(&worktree.path.join(".git"), &foreign.join(".git"))
        };
        let hook = ".git/hooks/reference-transaction";
        fixture.script(&fixture.repo, hook, "own hook", &swap);
        fixture.ran();

        let discarded = fixture
            .git
            .discard_task(worktree.task_id, &start, DiscardUncommitted::No)
            .await;

        fs::remove_file(fixture.repo.join(hook)).unwrap();
        let ran = fixture.ran();
        assert!(ran.contains("own hook"), "{case}");
        assert!(!ran.contains("foreign"), "{case}: {ran}");
        assert!(
            matches!(discarded, Err(Error::GitLinkReplaced { .. })),
            "{case}: {discarded:?}"
        );
        assert!(!read(&worktree.path, "work.txt").is_empty(), "{case}");
        assert_eq!(read(&other.path, "work.txt"), "other work\n", "{case}");
    }
}

#[tokio::test]
async fn an_edit_made_while_a_discard_saves_the_others_is_saved_too() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let start = head(&worktree.path);
    write(&worktree.path, "early.txt", "early\n");
    let hook = ".git/hooks/reference-transaction";
    let late = worktree.path.join("late.txt");
    let edit = format!("echo late > '{}'", late.display());
    fixture.script(&fixture.repo, hook, "own hook", &edit);
    let discard = || {
        let discarded = DiscardUncommitted::Yes;
        fixture
            .git
            .discard_task(worktree.task_id, &start, discarded)
    };

    let stopped = discard().await;

    assert!(
        matches!(&stopped, Err(Error::WorktreeDirty { files, .. }) if !files.is_empty()),
        "{stopped:?}"
    );
    assert_eq!(read(&worktree.path, "early.txt"), "early\n");
    assert_eq!(read(&worktree.path, "late.txt"), "late\n");
    fs::remove_file(fixture.repo.join(hook)).unwrap();
    let saved = discard().await.unwrap().saved_head;
    for (file, content) in [("early.txt", "early"), ("late.txt", "late")] {
        let kept = git(&fixture.repo, &["show", &format!("{saved}:{file}")]);
        assert_eq!(kept, content);
    }
    assert!(!worktree.path.exists());
}

#[tokio::test]
async fn an_edit_made_during_a_discard_without_edits_is_kept() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    let start = head(&worktree.path);
    let note = worktree.path.join("note.txt");
    let hook = ".git/hooks/reference-transaction";
    let edit = format!("echo late > '{}'", note.display());
    fixture.script(&fixture.repo, hook, "own hook", &edit);

    let discarded = fixture
        .git
        .discard_task(worktree.task_id, &start, DiscardUncommitted::No)
        .await;

    assert!(
        matches!(discarded, Err(Error::WorktreeDirty { .. })),
        "{discarded:?}"
    );
    assert_eq!(fs::read_to_string(note).unwrap(), "late\n");
}

#[tokio::test]
async fn a_review_checkout_is_only_removed_from_the_reviews_folder() {
    let fixture = Fixture::new();
    let head = head(&fixture.repo);
    let review = fixture
        .git
        .create_review_checkout("review", &head)
        .await
        .unwrap();
    let reviews = review.parent().unwrap();
    let own = fixture.temp.path().join("own");
    write(&own, "review/work.txt", "mine\n");
    write(&own, "review.diff", "mine\n");
    fs::rename(reviews, reviews.with_file_name("moved")).unwrap();
    symlink(&own, reviews).unwrap();

    let removed = fixture.git.remove_review_checkout(&review).await;

    assert!(
        matches!(removed, Err(Error::ReviewCheckoutNotOwned(_))),
        "{removed:?}"
    );
    assert_eq!(read(&own, "review/work.txt"), "mine\n");
    assert_eq!(read(&own, "review.diff"), "mine\n");
}

#[tokio::test]
async fn a_removal_that_stops_halfway_says_what_is_left() {
    let fixture = Fixture::new();
    let worktree = fixture.task().await;
    write(&worktree.path, "closed/work.txt", "work\n");
    let start = commit(&worktree.path, "work");
    let closed = worktree.path.join("closed");
    let mode = |mode| fs::set_permissions(&closed, PermissionsExt::from_mode(mode)).unwrap();
    let discard = || {
        let uncommitted = DiscardUncommitted::Yes;
        fixture
            .git
            .discard_task(worktree.task_id, &start, uncommitted)
    };
    mode(0o555);
    if fs::write(closed.join("probe"), "").is_ok() {
        return;
    }

    let stopped = discard().await.unwrap_err();

    let folder = worktree.path.to_string_lossy().into_owned();
    assert!(stopped.to_string().contains(&folder), "{stopped}");
    mode(0o755);
    let _ = fs::remove_file(worktree.path.join(".git"));
    let refused = discard().await.unwrap_err();
    assert!(
        matches!(refused, Error::GitLinkReplaced { .. }),
        "{refused:?}"
    );
    let message = refused.to_string();
    assert!(!message.contains("nothing was changed"), "{message}");
    git(&fixture.repo, &["worktree", "repair"]);
    discard().await.unwrap();
    assert!(!worktree.path.exists());
    let kept = format!("refs/crewdeck/kept/{}", worktree.task_id);
    let work = git(&fixture.repo, &["show", &format!("{kept}:closed/work.txt")]);
    assert_eq!(work, "work");
}

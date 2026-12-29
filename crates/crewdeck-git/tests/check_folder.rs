#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{Error, Git};
use crewdeck_types::ProjectId;
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    git: Git,
    project: ProjectId,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo with spaces");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Mona Tester"]);
        git(&repo, &["config", "user.email", "mona@example.test"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        fs::write(repo.join("old.txt"), "old\n").unwrap();
        Self {
            git: Git::new(repo.clone(), temp.path().join("worktrees")),
            repo,
            _temp: temp,
            project: ProjectId::new(),
        }
    }

    fn commit(&self, message: &str) -> String {
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", message]);
        git(&self.repo, &["rev-parse", "HEAD"])
    }

    async fn open(&self, head: &str) -> PathBuf {
        let folder = self
            .git
            .open_check_folder(self.project, head)
            .await
            .unwrap();
        folder.path().to_owned()
    }
}

#[tokio::test]
async fn the_next_commit_gets_a_clean_folder_that_keeps_ignored_files() {
    let fixture = Fixture::new();
    let first = fixture.commit("first");
    fs::remove_file(fixture.repo.join("old.txt")).unwrap();
    fs::write(fixture.repo.join("new.txt"), "new\n").unwrap();
    let second = fixture.commit("second");

    let path = fixture.open(&first).await;
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), first);
    fs::create_dir(path.join("target")).unwrap();
    fs::write(path.join("target/built"), "kept").unwrap();
    fs::write(path.join("stray.txt"), "stray").unwrap();
    fs::write(path.join("old.txt"), "changed").unwrap();
    fs::write(path.join("staged.txt"), "staged").unwrap();
    git(&path, &["add", "staged.txt"]);
    fs::create_dir(path.join("nested")).unwrap();
    git(&path.join("nested"), &["init", "-q"]);

    assert_eq!(fixture.open(&second).await, path);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), second);
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
    let mut names = fs::read_dir(&path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(names, [".git", ".gitignore", "new.txt", "target"]);
    assert_eq!(
        fs::read_to_string(path.join("target/built")).unwrap(),
        "kept"
    );
}

#[tokio::test]
async fn opening_leaves_the_project_and_its_branches_alone() {
    let fixture = Fixture::new();
    let head = fixture.commit("first");
    let refs = git(&fixture.repo, &["for-each-ref"]);
    fixture.open(&head).await;
    assert_eq!(git(&fixture.repo, &["for-each-ref"]), refs);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn a_broken_folder_is_made_again() {
    let fixture = Fixture::new();
    let head = fixture.commit("first");
    let path = fixture.open(&head).await;
    fs::write(path.join(".git"), "gitdir: nowhere\n").unwrap();
    assert_eq!(fixture.open(&head).await, path);
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);

    fs::remove_dir_all(&path).unwrap();
    assert_eq!(fixture.open(&head).await, path);
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn a_folder_whose_making_was_killed_is_made_again_or_removed() {
    for folder_is_there in [true, false] {
        let fixture = Fixture::new();
        let head = fixture.commit("first");
        let path = fixture.open(&head).await;
        let git_dir = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
        let stop_midway = || {
            fs::write(git_dir.join("locked"), "initializing\n").unwrap();
            if folder_is_there {
                fs::write(path.join(".git"), "").unwrap();
            } else {
                fs::remove_dir_all(&path).unwrap();
            }
        };
        stop_midway();
        assert_eq!(fixture.open(&head).await, path);
        assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
        assert_eq!(git(&path, &["status", "--porcelain"]), "");

        stop_midway();
        let removed = fixture.git.remove_check_folder(fixture.project).await;
        assert_eq!(removed.unwrap(), folder_is_there);
        assert!(!path.exists());
    }
}

#[tokio::test]
async fn an_unknown_commit_is_refused_without_touching_the_folder() {
    let fixture = Fixture::new();
    let head = fixture.commit("first");
    let path = fixture.open(&head).await;
    let unknown = "0".repeat(40);
    fixture
        .git
        .open_check_folder(fixture.project, &unknown)
        .await
        .unwrap_err();
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn a_folder_is_removed_only_while_no_check_uses_it() {
    let fixture = Fixture::new();
    let head = fixture.commit("first");
    assert!(
        !fixture
            .git
            .remove_check_folder(fixture.project)
            .await
            .unwrap()
    );

    let folder = fixture
        .git
        .open_check_folder(fixture.project, &head)
        .await
        .unwrap();
    let path = folder.path().to_owned();
    assert!(matches!(
        fixture.git.remove_check_folder(fixture.project).await,
        Err(Error::CheckFolderInUse)
    ));
    drop(folder);

    assert!(
        fixture
            .git
            .remove_check_folder(fixture.project)
            .await
            .unwrap()
    );
    assert!(!path.exists());
    assert_eq!(
        git(&fixture.repo, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        1
    );
}

#[tokio::test]
async fn a_folder_is_removed_when_the_repository_is_gone() {
    let fixture = Fixture::new();
    let head = fixture.commit("first");
    let path = fixture.open(&head).await;
    fs::remove_dir_all(&fixture.repo).unwrap();
    for removed in [true, false] {
        assert_eq!(
            fixture
                .git
                .remove_check_folder(fixture.project)
                .await
                .unwrap(),
            removed
        );
    }
    assert!(!path.exists());
}

#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crewdeck_git::{CloneAddress, Error, repo_root};

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .current_dir(dir)
        .args(["-c", "user.name=Test", "-c", "user.email=test@localhost"])
        .args(args)
        .status()
        .unwrap();
    assert!(done.success(), "{args:?}");
}

fn repository(dir: &Path) -> PathBuf {
    let repo = dir.join("demo.git");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    fs::write(repo.join("a.txt"), "a").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    repo
}

fn names(dir: &Path) -> Vec<String> {
    let mut names = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test]
async fn a_clone_appears_whole_in_a_new_or_an_empty_folder() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repository(dir.path());
    let address = CloneAddress::parse(repo.to_str().unwrap()).unwrap();
    assert_eq!(address.name(), "demo");
    fs::create_dir(dir.path().join("empty")).unwrap();
    for folder in ["new/deep/demo", "empty"] {
        let folder = dir.path().join(folder);
        address.clone_into(&folder).await.unwrap();
        assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "a");
        assert_eq!(
            repo_root(&folder).await.unwrap().canonicalize().unwrap(),
            folder.canonicalize().unwrap()
        );
        assert!(
            names(folder.parent().unwrap())
                .iter()
                .all(|name| !name.starts_with(".crewdeck-clone"))
        );
    }
}

#[tokio::test]
async fn a_used_folder_is_not_touched_and_a_failed_clone_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repository(dir.path());
    let used = dir.path().join("used");
    fs::create_dir(&used).unwrap();
    fs::write(used.join("mine.txt"), "mine").unwrap();
    let address = CloneAddress::parse(repo.to_str().unwrap()).unwrap();
    let error = address.clone_into(&used).await.unwrap_err();
    assert!(matches!(error, Error::CloneFolderUsed(_)), "{error}");
    assert_eq!(names(&used), ["mine.txt"]);

    let before = names(dir.path());
    let missing = dir.path().join("missing");
    let address = CloneAddress::parse(missing.to_str().unwrap()).unwrap();
    let error = address
        .clone_into(&dir.path().join("copy"))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NotCloned { .. }), "{error}");
    assert_eq!(names(dir.path()), before);

    let relative = address.clone_into(Path::new("copy")).await.unwrap_err();
    assert!(matches!(relative, Error::Invalid(_)), "{relative}");
}

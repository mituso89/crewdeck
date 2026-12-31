#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::fs;
use std::path::Path;
use std::process::Command;

use crewdeck_git::Git;

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
async fn the_first_short_text_file_is_found_whatever_its_case() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join(".github")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Mona Tester"]);
    git(&repo, &["config", "user.email", "mona@example.test"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    fs::write(repo.join(".github/PULL_REQUEST_TEMPLATE.md"), "## What\n").unwrap();
    fs::write(repo.join("template.md"), "root\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "initial"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("template.md"), "not committed\n").unwrap();
    let access = Git::new(repo, temp.path().join("worktrees"));
    let read =
        async |paths: &[&str], most| access.first_text_file(&head, paths, most).await.unwrap();

    let both = [".github/pull_request_template.md", "template.md"];
    assert_eq!(read(&both, 100).await.as_deref(), Some("## What\n"));
    assert_eq!(
        read(&["docs/template.md", "template.md"], 100)
            .await
            .as_deref(),
        Some("root\n")
    );
    assert_eq!(read(&both, 3).await, None);
    assert_eq!(read(&["missing.md"], 100).await, None);
}

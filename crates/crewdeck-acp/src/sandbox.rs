use std::path::{Path, PathBuf};

use crewdeck_git::HELD_REF_FOLDER;

const TEMP_DIR: &str = "crewdeck-tmp";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxPaths {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub deny: Vec<PathBuf>,
    pub temp: Option<PathBuf>,
}

impl SandboxPaths {
    #[must_use]
    pub fn for_git_worktree(repo: &Path, worktree: &Path, branch: &str) -> Self {
        let Some(common) = common_dir(repo) else {
            return Self::default();
        };
        let Some(admin) = linked_git_dir(worktree) else {
            return Self::default();
        };
        if admin.parent() != Some(common.join("worktrees").as_path()) {
            return Self::default();
        }
        let mut write = vec![common.join("objects"), admin.clone()];
        if let Some(namespace) = branch_namespace(branch)
            && common.join("refs/heads").is_dir()
        {
            write.push(common.join(&namespace));
            write.push(common.join(&namespace).join(HELD_REF_FOLDER));
            write.push(common.join("logs").join(&namespace));
        }
        Self {
            read: vec![
                admin.join("commondir"),
                admin.join("gitdir"),
                admin.join("config.worktree"),
                common,
            ],
            write,
            deny: Vec::new(),
            temp: Some(admin.join(TEMP_DIR)),
        }
    }
}

fn linked_git_dir(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let dir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    worktree.join(dir).canonicalize().ok()
}

fn common_dir(repo: &Path) -> Option<PathBuf> {
    let dot_git = repo.join(".git");
    if dot_git.is_dir() {
        return dot_git.canonicalize().ok();
    }
    let git_dir = linked_git_dir(repo)?;
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => git_dir.join(text.trim()).canonicalize().ok(),
        Err(_) => Some(git_dir),
    }
}

fn branch_namespace(branch: &str) -> Option<PathBuf> {
    let namespace = Path::new(branch)
        .parent()
        .filter(|namespace| !namespace.as_os_str().is_empty())?;
    Some(Path::new("refs/heads").join(namespace))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::SandboxPaths;

    fn git(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn committed_repo() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("main");
        std::fs::create_dir_all(&main).unwrap();
        git(&main, &["init"]);
        git(&main, &["config", "user.name", "test"]);
        git(&main, &["config", "user.email", "test@example.com"]);
        std::fs::write(main.join("seed.txt"), "seed").unwrap();
        git(&main, &["add", "seed.txt"]);
        git(&main, &["commit", "-q", "-m", "seed"]);
        (temp, main)
    }

    fn worktree(main: &Path, branch: &str, name: &str) -> PathBuf {
        let worktree = main.parent().unwrap().join(name);
        git(
            main,
            &["worktree", "add", "-b", branch, &worktree.to_string_lossy()],
        );
        worktree
    }

    #[test]
    fn a_namespaced_task_worktree_reads_the_common_dir_and_writes_its_own_records() {
        let (_temp, main) = committed_repo();
        let worktree = worktree(&main, "crewdeck/work/x/task", "wt");
        let sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/x/task");
        let common = main.join(".git").canonicalize().unwrap();
        let admin = common.join("worktrees").join("wt").canonicalize().unwrap();
        for expected in [
            common.clone(),
            admin.join("commondir"),
            admin.join("gitdir"),
            admin.join("config.worktree"),
        ] {
            assert!(
                sandbox.read.contains(&expected),
                "missing {expected:?} in {:?}",
                sandbox.read
            );
        }
        assert_eq!(
            sandbox.write,
            vec![
                common.join("objects"),
                admin.clone(),
                common.join("refs/heads/crewdeck/work/x"),
                common.join("refs/heads/crewdeck/work/x/keep"),
                common.join("logs/refs/heads/crewdeck/work/x"),
            ]
        );
        assert!(sandbox.deny.is_empty());
        let temp = sandbox.temp.unwrap();
        assert!(temp.starts_with(&admin) && temp != admin, "{temp:?}");
    }

    #[test]
    fn records_rewritten_by_a_builder_do_not_change_the_grants() {
        let (temp, main) = committed_repo();
        let worktree = worktree(&main, "crewdeck/work/x/task", "wt");
        let before = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/x/task");
        let other = temp.path().join("other");
        std::fs::create_dir_all(other.join("objects")).unwrap();
        git(&main, &["branch", "release/one"]);
        let admin = main.join(".git/worktrees/wt");
        std::fs::write(
            admin.join("commondir"),
            other.to_string_lossy().into_owned(),
        )
        .unwrap();
        std::fs::write(admin.join("HEAD"), "ref: refs/heads/release/one\n").unwrap();
        assert_eq!(
            SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/x/task"),
            before
        );
    }

    #[test]
    fn grants_stay_when_git_removes_the_empty_branch_folder() {
        let (_temp, main) = committed_repo();
        let worktree = worktree(&main, "crewdeck/work/x/task", "wt");
        let before = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/x/task");
        git(&main, &["pack-refs", "--all", "--prune"]);
        git(&main, &["branch", "crewdeck/work/y/task"]);
        git(&main, &["branch", "-D", "crewdeck/work/y/task"]);
        assert!(!main.join(".git/refs/heads/crewdeck/work").exists());
        assert_eq!(
            SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/x/task"),
            before
        );
    }

    #[test]
    fn a_worktree_of_another_repository_gets_the_default_sandbox() {
        let (_temp, main) = committed_repo();
        let (_other_temp, other) = committed_repo();
        let foreign = worktree(&other, "crewdeck/work/x/task", "wt");
        assert_eq!(
            SandboxPaths::for_git_worktree(&main, &foreign, "crewdeck/work/x/task"),
            SandboxPaths::default()
        );
    }

    #[test]
    fn a_project_that_is_itself_a_linked_worktree_grants_its_common_dir() {
        let (_temp, main) = committed_repo();
        let project = worktree(&main, "project", "project");
        let task = worktree(&project, "crewdeck/work/x/task", "wt");
        assert_eq!(
            SandboxPaths::for_git_worktree(&project, &task, "crewdeck/work/x/task"),
            SandboxPaths::for_git_worktree(&main, &task, "crewdeck/work/x/task")
        );
        assert!(
            SandboxPaths::for_git_worktree(&project, &task, "crewdeck/work/x/task")
                .read
                .contains(&main.join(".git").canonicalize().unwrap())
        );
    }

    #[test]
    fn a_top_level_branch_worktree_gets_no_refs_write() {
        let (_temp, main) = committed_repo();
        let worktree = worktree(&main, "main2", "wt2");
        let sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "main2");
        let common = main.join(".git").canonicalize().unwrap();
        assert!(sandbox.read.contains(&common));
        assert_eq!(
            sandbox.write,
            vec![common.join("objects"), common.join("worktrees/wt2")]
        );
    }

    #[test]
    fn a_plain_repo_gets_the_default_sandbox() {
        let (_temp, main) = committed_repo();
        assert!(main.join(".git").is_dir());
        assert_eq!(
            SandboxPaths::for_git_worktree(&main, &main, "crewdeck/work/x/task"),
            SandboxPaths::default()
        );
    }

    #[test]
    fn a_non_repo_gets_the_default_sandbox() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            SandboxPaths::for_git_worktree(temp.path(), temp.path(), "crewdeck/work/x/task"),
            SandboxPaths::default()
        );
    }
}

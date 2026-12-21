use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SandboxPaths {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub deny: Vec<PathBuf>,
}

impl SandboxPaths {
    #[must_use]
    pub fn for_git_worktree(worktree: &Path) -> Self {
        let Some(admin) = linked_git_dir(worktree) else {
            return Self::default();
        };
        let Some(common) = common_dir(&admin) else {
            return Self::default();
        };
        let mut write = vec![common.join("objects"), admin.clone()];
        if let Some(namespace) = branch_namespace(&admin) {
            write.push(common.join(&namespace));
            write.push(common.join("logs").join(&namespace));
        }
        write.retain(|path| path.is_dir());
        Self {
            read: vec![common],
            write,
            deny: Vec::new(),
        }
    }
}

fn linked_git_dir(worktree: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(worktree.join(".git")).ok()?;
    let dir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    worktree.join(dir).canonicalize().ok()
}

fn common_dir(admin: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(admin.join("commondir")).ok()?;
    admin.join(text.trim()).canonicalize().ok()
}

fn branch_namespace(admin: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(admin.join("HEAD")).ok()?;
    let reference = Path::new(text.trim().strip_prefix("ref:")?.trim());
    if !reference.starts_with("refs/heads")
        || !reference
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let namespace = reference.parent()?;
    (namespace.components().count() > 2).then(|| namespace.to_path_buf())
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
        let worktree = worktree(&main, "crewdeck/task/x", "wt");
        let sandbox = SandboxPaths::for_git_worktree(&worktree);
        let common = main.join(".git").canonicalize().unwrap();
        let admin = common.join("worktrees").join("wt").canonicalize().unwrap();
        assert_eq!(sandbox.read, vec![common.clone()]);
        for expected in [
            common.join("objects"),
            admin,
            common.join("refs/heads/crewdeck/task"),
            common.join("logs/refs/heads/crewdeck/task"),
        ] {
            assert!(
                sandbox.write.contains(&expected),
                "missing {expected:?} in {:?}",
                sandbox.write
            );
        }
        assert!(sandbox.deny.is_empty());
    }

    #[test]
    fn a_top_level_branch_worktree_gets_no_refs_write() {
        let (_temp, main) = committed_repo();
        let worktree = worktree(&main, "main2", "wt2");
        let sandbox = SandboxPaths::for_git_worktree(&worktree);
        let common = main.join(".git").canonicalize().unwrap();
        assert_eq!(sandbox.read, vec![common.clone()]);
        assert!(
            sandbox
                .write
                .iter()
                .all(|path| !path.starts_with(common.join("refs"))),
            "unexpected refs write: {:?}",
            sandbox.write
        );
        assert!(sandbox.write.contains(&common.join("objects")));
    }

    #[test]
    fn a_plain_repo_gets_the_default_sandbox() {
        let (_temp, main) = committed_repo();
        assert!(main.join(".git").is_dir());
        assert_eq!(
            SandboxPaths::for_git_worktree(&main),
            SandboxPaths::default()
        );
    }

    #[test]
    fn a_non_repo_gets_the_default_sandbox() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            SandboxPaths::for_git_worktree(temp.path()),
            SandboxPaths::default()
        );
    }
}

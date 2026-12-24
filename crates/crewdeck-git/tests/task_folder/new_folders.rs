use std::fs;
use std::path::{Path, PathBuf};

use crewdeck_git::Git;
use crewdeck_types::{SavedStart, TaskId};
use tempfile::TempDir;

use crate::support::*;

struct PartialClone {
    temp: TempDir,
    repo: PathBuf,
    git: Git,
}

impl PartialClone {
    fn new(is_sparse: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path();
        let source = folder.join("source");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        for (file, content) in [("in/a.txt", "a\n"), ("out/b.txt", "b\n")] {
            write(&source, file, content);
        }
        commit_as_test(&source);
        git(folder, &["clone", "-q", "--bare", "source", "origin.git"]);
        for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
            git(&folder.join("origin.git"), &["config", key, "true"]);
        }
        let clone = [
            "clone",
            "-q",
            "-c",
            SAME_LINE_ENDS,
            "--no-local",
            "--filter=blob:none",
            "origin.git",
            "project",
        ];
        git(folder, &clone);
        let repo = folder.join("project");
        for (key, value) in [("user.name", "t"), ("user.email", "t@example.test")] {
            git(&repo, &["config", key, value]);
        }
        if is_sparse {
            git(&repo, &["sparse-checkout", "set", "in"]);
        }
        let git = Git::new(repo.clone(), folder.join("tasks"));
        Self { temp, repo, git }
    }

    fn add_branch(&self, name: &str, files: &[(&str, &str)]) -> String {
        let source = self.temp.path().join("source");
        git(&source, &["switch", "-q", "-c", name, "main"]);
        for (file, content) in files {
            write(&source, file, content);
        }
        let head = commit_as_test(&source);
        git(&source, &["push", "-q", "../origin.git", name]);
        git(&self.repo, &["fetch", "-q", "origin"]);
        git(&self.repo, &["branch", name, &format!("origin/{name}")]);
        head
    }

    fn go_offline(&self) {
        let origin = self.temp.path().join("origin.git");
        fs::rename(origin, self.temp.path().join("gone.git")).unwrap();
    }

    fn missing_files_of(&self, commit: &str) -> usize {
        let list = [
            "rev-list",
            "--objects",
            "--missing=print",
            "--no-walk",
            commit,
        ];
        let objects = git(&self.repo, &list);
        objects.lines().filter(|line| line.starts_with('?')).count()
    }
}

fn commit_as_test(repo: &Path) -> String {
    for (key, value) in [("user.name", "t"), ("user.email", "t@example.test")] {
        git(repo, &["config", key, value]);
    }
    commit(repo, "files")
}

#[tokio::test]
async fn a_task_starts_without_network_when_a_partial_clone_has_the_files_it_needs() {
    for is_sparse in [false, true] {
        let clone = PartialClone::new(is_sparse);
        clone.add_branch("next", &[("in/a.txt", "a2\n"), ("out/b.txt", "b2\n")]);
        let online = clone.git.create_worktree(TaskId::new(), "next").await;
        assert_eq!(read(&online.unwrap().path, "in/a.txt"), "a2\n");
        assert_eq!(clone.missing_files_of("next") > 0, is_sparse);
        clone.go_offline();

        let offline = clone.git.create_worktree(TaskId::new(), "next").await;

        let folder = offline.unwrap().path;
        assert_eq!(read(&folder, "in/a.txt"), "a2\n");
        assert_eq!(folder.join("out/b.txt").exists(), !is_sparse);
    }
}

#[tokio::test]
async fn work_of_an_earlier_task_starts_without_network_when_its_files_are_there() {
    for is_missing in [false, true] {
        let clone = PartialClone::new(true);
        let work = clone.add_branch("work", &[("in/a.txt", "work\n")]);
        clone.add_branch("next", &[("in/a.txt", "a2\n"), ("out/b.txt", "b2\n")]);
        for branch in ["next", "work"].iter().take(if is_missing { 1 } else { 2 }) {
            let online = clone.git.create_worktree(TaskId::new(), branch).await;
            online.unwrap();
        }
        git(&clone.repo, &["switch", "-q", "next"]);
        let earlier = TaskId::new();
        let branch = format!("crewdeck/task/{earlier}");
        git(&clone.repo, &["branch", &branch, &work]);
        git(&clone.repo, &["update-ref", &Git::kept_ref(earlier), &work]);
        let saved = SavedStart {
            from_task_id: earlier,
            base: "next".to_owned(),
            head: work.clone(),
            start: work,
        };
        clone.go_offline();

        let (next, again) = (TaskId::new(), TaskId::new());
        let started = [
            clone.git.create_worktree(next, &branch).await,
            clone.git.create_worktree_from_saved(again, &saved).await,
        ];

        for (task, started) in [next, again].iter().zip(started) {
            let folder = clone.git.worktrees().join(task.to_string());
            if is_missing {
                let error = started.unwrap_err().to_string();
                assert!(error.contains("origin.git"), "{error}");
                assert!(!folder.exists());
            } else {
                started.unwrap();
                assert_eq!(read(&folder, "in/a.txt"), "work\n");
            }
        }
    }
}

#[cfg(unix)]
mod quit {
    use std::time::Duration;

    use crewdeck_git::{Error, TaskWorktree};

    use super::*;

    fn hang(started: &Path) -> String {
        format!("echo $$ > '{}'; exec sleep 600", started.display())
    }

    fn hang_fetches(clone: &PartialClone) -> PathBuf {
        let started = clone.temp.path().join("started");
        let pack = clone.temp.path().join("pack");
        fs::write(&pack, hang(&started)).unwrap();
        let pack = format!("sh '{}'", pack.display());
        git(&clone.repo, &["config", "remote.origin.uploadpack", &pack]);
        started
    }

    fn add_program(path: &Path, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn add_hook(repo: &Path, name: &str, script: &str) {
        fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        add_program(&repo.join(".git/hooks").join(name), script);
    }

    async fn quit_when(
        started: &Path,
        git: &Git,
        create: impl Future<Output = Result<TaskWorktree, Error>>,
    ) -> (String, Result<TaskWorktree, Error>) {
        let quit = async {
            let pid = written_pid(started).await;
            crewdeck_git::end_fetching_missing_files(git.worktrees()).await;
            pid
        };
        let both = async { tokio::join!(quit, create) };
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, both).await.unwrap()
    }

    fn assert_stopped(created: &Result<TaskWorktree, Error>) {
        assert!(
            matches!(created, Err(Error::MissingFilesStopped)),
            "{created:?}"
        );
    }

    fn records(repo: &Path) -> [String; 3] {
        [
            git(repo, &["for-each-ref"]),
            git(repo, &["worktree", "list", "--porcelain"]),
            git(repo, &["config", "--local", "--list"]),
        ]
    }

    #[tokio::test]
    async fn a_quit_ends_the_fetch_for_a_new_task_folder_and_leaves_nothing() {
        for is_sparse in [false, true] {
            let clone = PartialClone::new(is_sparse);
            clone.add_branch("next", &[("in/a.txt", "a2\n")]);
            let started = hang_fetches(&clone);
            let before = records(&clone.repo);
            let task = TaskId::new();
            let create = clone.git.create_worktree(task, "next");

            let (pid, created) = quit_when(&started, &clone.git, create).await;

            assert_stopped(&created);
            ends(&pid).await;
            assert!(!clone.git.worktrees().join(task.to_string()).exists());
            assert_eq!(records(&clone.repo), before);
            let git_data = fs::read_dir(clone.repo.join(".git/worktrees"));
            assert!(git_data.is_err() || git_data.unwrap().next().is_none());

            let unset = ["config", "--unset", "remote.origin.uploadpack"];
            git(&clone.repo, &unset);
            crewdeck_git::allow_fetching_missing_files(clone.git.worktrees());
            let again = clone.git.create_worktree(task, "next").await.unwrap();
            assert_eq!(read(&again.path, "in/a.txt"), "a2\n");
        }
    }

    #[tokio::test]
    async fn the_fetch_for_a_new_task_folder_never_waits_for_an_answer() {
        let clone = PartialClone::new(false);
        clone.add_branch("next", &[("in/a.txt", "a2\n")]);
        let ssh = clone.temp.path().join("ssh");
        let script = "case \"$*\" in *BatchMode=yes*) echo 'needs an answer' >&2; exit 255 ;; esac; exec sleep 600";
        add_program(&ssh, script);
        let ssh = ssh.to_string_lossy();
        for (key, value) in [
            ("core.sshCommand", ssh.as_ref()),
            ("remote.origin.url", "ssh://host.invalid/project.git"),
        ] {
            git(&clone.repo, &["config", key, value]);
        }
        let task = TaskId::new();
        let create = clone.git.create_worktree(task, "next");

        let created = tokio::time::timeout(Duration::from_secs(20), create).await;

        let error = created.unwrap().unwrap_err().to_string();
        assert!(error.contains("needs an answer"), "{error}");
        assert!(!clone.git.worktrees().join(task.to_string()).exists());
    }

    #[tokio::test]
    async fn a_quit_ends_a_project_hook_of_a_new_task_folder_only_in_a_partial_clone() {
        let clone = PartialClone::new(false);
        let started = clone.temp.path().join("started");
        add_hook(&clone.repo, "post-checkout", &hang(&started));
        let task = TaskId::new();
        let create = clone.git.create_worktree(task, "main");
        let (pid, created) = quit_when(&started, &clone.git, create).await;
        assert_stopped(&created);
        ends(&pid).await;
        assert!(!clone.git.worktrees().join(task.to_string()).exists());

        let fixture = Fixture::new();
        let started = fixture.root().join("started");
        let go_on = fixture.root().join("go on");
        let wait = format!(
            "echo $$ > '{}'; until [ -e '{}' ]; do sleep 0.02; done",
            started.display(),
            go_on.display()
        );
        add_hook(&fixture.repo, "post-checkout", &wait);
        let create = fixture.git.create_worktree(task, "main");
        let quit = async {
            written_pid(&started).await;
            crewdeck_git::end_fetching_missing_files(fixture.git.worktrees()).await;
            fs::write(&go_on, "").unwrap();
        };
        let ((), created) = tokio::join!(quit, create);
        assert_eq!(read(&created.unwrap().path, "work.txt"), "start\n");
    }

    #[tokio::test]
    async fn a_folder_that_a_new_task_folder_did_not_make_is_never_removed() {
        let clone = PartialClone::new(false);
        clone.add_branch("next", &[("in/a.txt", "a2\n")]);
        let task = TaskId::new();
        let folder = clone.git.worktrees().join(task.to_string());
        write(&folder, "mine.txt", "mine\n");
        let created = clone.git.create_worktree(task, "next").await;
        assert!(
            matches!(created, Err(Error::AlreadyExists(_))),
            "{created:?}"
        );
        assert_eq!(read(&folder, "mine.txt"), "mine\n");

        let task = TaskId::new();
        let folder = clone.git.worktrees().join(task.to_string());
        let started = clone.temp.path().join("started");
        let path = folder.display();
        let make = format!("mkdir '{path}'; echo mine > '{path}/mine.txt'");
        let script = format!("{make}; {}", hang(&started));
        add_hook(&clone.repo, "reference-transaction", &script);
        let create = clone.git.create_worktree(task, "next");
        let quit = async {
            let pid = written_pid(&started).await;
            fs::remove_file(clone.repo.join(".git/hooks/reference-transaction")).unwrap();
            crewdeck_git::end_fetching_missing_files(clone.git.worktrees()).await;
            pid
        };
        let (pid, created) = tokio::join!(quit, create);
        assert_stopped(&created);
        ends(&pid).await;
        assert_eq!(read(&folder, "mine.txt"), "mine\n");
    }

    #[tokio::test]
    async fn a_quit_ends_the_fetch_of_a_task_that_starts_again_in_a_project_with_a_filter() {
        for missing_in in ["work", "next"] {
            let clone = PartialClone::new(true);
            let rule = ("out/.gitattributes", "*.txt -text\n");
            let own = ("in/a.txt", "a2\n");
            let files = |name| {
                if missing_in == name {
                    [own, rule]
                } else {
                    [own, own]
                }
            };
            let work = clone.add_branch("work", &files("work"));
            clone.add_branch("next", &files("next"));
            git(&clone.repo, &["show", &format!("{work}:in/a.txt")]);
            git(&clone.repo, &["config", "filter.f.clean", "cat"]);
            let earlier = TaskId::new();
            let kept = Git::kept_ref(earlier);
            git(&clone.repo, &["update-ref", &kept, &work]);
            let saved = SavedStart {
                from_task_id: earlier,
                base: "next".to_owned(),
                head: work.clone(),
                start: work,
            };
            let started = hang_fetches(&clone);
            let task = TaskId::new();
            let create = clone.git.create_worktree_from_saved(task, &saved);

            let (pid, created) = quit_when(&started, &clone.git, create).await;

            assert_stopped(&created);
            ends(&pid).await;
            assert!(!clone.git.worktrees().join(task.to_string()).exists());
        }
    }
}

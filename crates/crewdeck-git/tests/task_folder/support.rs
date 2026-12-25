use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crewdeck_git::{DiscardUncommitted, Git, SyncOutcome, TaskWorktree};
use crewdeck_types::{SavedStart, TaskId};
use tempfile::TempDir;

pub(crate) const HOOKS: [&str; 8] = [
    "post-checkout",
    "post-index-change",
    "post-merge",
    "pre-auto-gc",
    "pre-commit",
    "pre-push",
    "post-rewrite",
    "reference-transaction",
];

pub(crate) const NO_HOOKS: &str = "core.hooksPath=/dev/null";
pub(crate) const SAME_LINE_ENDS: &str = "core.autocrlf=false";
pub(crate) const NO_MONITOR: &str = "core.fsmonitor=false";

pub(crate) struct Fixture {
    _temp: TempDir,
    pub(crate) repo: PathBuf,
    pub(crate) git: Git,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        Self::with_task_folders_in("crewdeck worktrees")
    }

    pub(crate) fn with_task_folders_in(name: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = long_path(temp.path());
        let repo = root.join("it's a 100% project");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        use_test_settings(&repo);
        write(&repo, "work.txt", "start\n");
        write(&repo, ".gitignore", "ignored/\n");
        commit(&repo, "initial");
        let worktrees = root.join(name);
        Self {
            git: Git::new(repo.clone(), worktrees),
            repo,
            _temp: temp,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        self.repo.parent().unwrap()
    }

    pub(crate) fn log(&self) -> PathBuf {
        self.root().join("ran.log")
    }

    pub(crate) fn ran(&self) -> String {
        let text = fs::read_to_string(self.log()).unwrap_or_default();
        let _ = fs::remove_file(self.log());
        text
    }

    pub(crate) fn assert_quiet(&self, step: &str) {
        assert_eq!(self.ran(), "", "a crewmate's program ran: {step}");
    }

    pub(crate) fn script(&self, dir: &Path, relative: &str, label: &str, tail: &str) {
        let log = self.log().to_string_lossy().replace('\\', "/");
        write(
            dir,
            relative,
            &format!("#!/bin/sh\necho '{label}' >> '{log}'\n{tail}\n"),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.join(relative), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    pub(crate) async fn task(&self) -> TaskWorktree {
        self.git
            .create_worktree(TaskId::new(), "main")
            .await
            .unwrap()
    }

    pub(crate) fn add_origin(&self) -> PathBuf {
        let origin = self.root().join("origin.git");
        if !origin.exists() {
            let format = quiet_git(&self.repo, &["rev-parse", "--show-object-format"]);
            let format = format!("--object-format={format}");
            let folder = origin.to_string_lossy();
            git(self.root(), &["init", "-q", "--bare", &format, &folder]);
        }
        let url = origin.to_string_lossy().into_owned();
        quiet_git(&self.repo, &["config", "remote.origin.url", &url]);
        quiet_git(&self.repo, &["push", "-q", "--no-verify", "origin", "main"]);
        self.ran();
        origin
    }

    pub(crate) async fn use_pull_request_calls(&self, worktree: &TaskWorktree) {
        let head = head(&worktree.path);
        let main = quiet_git(&self.repo, &["merge-base", "main", &head]);
        let earlier = git_output(&self.repo, &["config", "--get", "remote.origin.url"]);
        let origin = self.add_origin();
        let start = self
            .git
            .change_start_on_origin("main", &head, true)
            .await
            .unwrap();
        self.assert_quiet("start of the change");
        assert_eq!(start, Some(main));
        rewrite_later(&worktree.path, "work.txt");
        self.git.push_task_branch(worktree, &head).await.unwrap();
        self.assert_quiet("push");
        assert_eq!(git(&origin, &["rev-parse", &worktree.branch]), head);
        if earlier.status.success() {
            let url = String::from_utf8(earlier.stdout).unwrap();
            quiet_git(&self.repo, &["config", "remote.origin.url", url.trim()]);
        } else {
            quiet_git(&self.repo, &["config", "--unset", "remote.origin.url"]);
        }
    }

    pub(crate) async fn use_every_call(&self, worktree: &TaskWorktree) -> TaskWorktree {
        let path = &worktree.path;
        let task = worktree.task_id;
        self.ran();
        rewrite_later(path, "work.txt");
        self.git.open_worktree(task).await.unwrap();
        self.assert_quiet("open");
        self.git.inspect(worktree).await.unwrap();
        self.assert_quiet("inspect");
        rewrite_later(path, "work.txt");
        self.git.has_ignored_files(path).await.unwrap();
        self.assert_quiet("ignored files");
        self.use_pull_request_calls(worktree).await;

        let head = head(path);
        let next = child_commit(&self.repo, &head);
        rewrite_later(path, "work.txt");
        let synced = self
            .git
            .apply_task_branch(worktree, &next, &[])
            .await
            .unwrap();
        self.assert_quiet("cloud work");
        assert_eq!(synced, SyncOutcome::Updated { head: next.clone() });

        let review = self
            .git
            .create_review_checkout("review", &next)
            .await
            .unwrap();
        self.git
            .review_material(&review, "main", &next, "review")
            .await
            .unwrap();
        self.git.remove_review_checkout(&review).await.unwrap();
        self.assert_quiet("review");

        write(path, "unfinished.txt", "unfinished\n");
        rewrite_later(path, "work.txt");
        self.git.validate_discard(task, &next).await.unwrap();
        let report = self
            .git
            .discard_task(task, &next, DiscardUncommitted::Yes)
            .await
            .unwrap();
        self.assert_quiet("discard");
        assert_ne!(report.saved_head, next);

        let saved = SavedStart {
            from_task_id: task,
            base: "main".to_owned(),
            head: next,
            start: report.saved_head,
        };
        let again = self
            .git
            .create_worktree_from_saved(TaskId::new(), &saved)
            .await
            .unwrap();
        self.assert_quiet("start again");
        assert_eq!(read(&again.path, "unfinished.txt"), "unfinished\n");
        rewrite_later(&again.path, "work.txt");
        self.git
            .move_unstarted_worktree(&again, "main")
            .await
            .unwrap();
        self.assert_quiet("move");
        self.git
            .discard(&again, DiscardUncommitted::No)
            .await
            .unwrap();
        self.assert_quiet("discard without edits");
        again
    }
}

pub(crate) fn use_test_settings(repo: &Path) {
    for (key, value) in [
        ("user.name", "crewdeck test"),
        ("user.email", "crewdeck@example.test"),
        ("core.autocrlf", "false"),
    ] {
        git(repo, &["config", key, value]);
    }
}

fn long_path(path: &Path) -> PathBuf {
    let full = path.canonicalize().unwrap();
    let plain = full.to_str().and_then(|full| full.strip_prefix(r"\\?\"));
    plain.map(PathBuf::from).unwrap_or(full)
}

pub(crate) fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.current_dir(dir).args(args).output().unwrap()
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_output(dir, args);
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub(crate) fn quiet_git(dir: &Path, args: &[&str]) -> String {
    let mut quiet = vec![
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        "-c",
        "user.name=crewdeck test",
        "-c",
        "user.email=crewdeck@example.test",
    ];
    quiet.extend(args);
    git(dir, &quiet)
}

pub(crate) fn as_helper(program: &str) -> String {
    if cfg!(windows) {
        format!("!'{program}'")
    } else {
        format!("!{}", program.replace(' ', "\\ "))
    }
}

pub(crate) fn written_forms(fixture: &Fixture, path: &Path) -> Vec<String> {
    let root = fixture.root();
    let from_project = path
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let full = path.to_string_lossy().replace('\\', "/");
    let from_root = full.split_once(':').map_or(full.as_str(), |(_, rest)| rest);
    let up = "/..".repeat(15);
    let parent = path.parent().unwrap();
    let again = parent.file_name().unwrap().to_string_lossy();
    let mut forms = vec![
        full.replacen('/', "//", 3),
        full.replacen('/', "/./", 3),
        full.replace(&format!("/{again}/"), &format!("/{again}/../{again}/")),
        format!("~{up}{from_root}"),
        format!("%(prefix){up}{from_root}"),
        full.clone(),
        format!("../{from_project}"),
    ];
    #[cfg(unix)]
    {
        let link = root.join("another name");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(parent, &link).unwrap();
        let name = path.file_name().unwrap();
        forms.push(link.join(name).to_string_lossy().into_owned());
    }
    let home = std::env::home_dir().unwrap();
    let user = home.file_name().unwrap().to_string_lossy().into_owned();
    let own_home = format!("~{user}{up}{from_root}");
    let optional = format!(":(optional)~{up}{from_root}");
    for form in [own_home, optional] {
        let setting = format!("a.b={form}");
        let asked = ["-c", &setting, "config", "--type=path", "a.b"];
        let answer = git_output(parent, &asked);
        let text = String::from_utf8_lossy(&answer.stdout).into_owned();
        if answer.status.success() && Path::new(text.trim()).exists() {
            forms.push(form);
        }
    }
    if cfg!(windows) {
        forms.push(full.replace('/', "\\"));
        forms.push(full.to_uppercase());
    }
    forms
}

pub(crate) fn copies_of_settings(fixture: &Fixture) -> usize {
    let folder = fixture.git.worktrees().with_file_name("git-settings");
    fs::read_dir(folder).map_or(0, Iterator::count)
}

pub(crate) fn head(dir: &Path) -> String {
    quiet_git(dir, &["rev-parse", "HEAD"])
}

pub(crate) fn commit(dir: &Path, message: &str) -> String {
    quiet_git(dir, &["add", "-A"]);
    quiet_git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

pub(crate) fn child_commit(repo: &Path, parent: &str) -> String {
    let blob = {
        let source = repo.join(".git").join("cloud.txt");
        fs::write(&source, "cloud\n").unwrap();
        quiet_git(
            repo,
            &["hash-object", "-w", "--no-filters", ".git/cloud.txt"],
        )
    };
    let index = repo.join(".git").join("cloud-index");
    let staged = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(repo)
            .env("GIT_INDEX_FILE", &index)
            .args(["-c", NO_HOOKS, "-c", NO_MONITOR])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    staged(&["read-tree", parent]);
    let entry = format!("100644,{blob},cloud.txt");
    staged(&["update-index", "--add", "--cacheinfo", &entry]);
    let tree = staged(&["write-tree"]);
    quiet_git(repo, &["commit-tree", "-p", parent, "-m", "cloud", &tree])
}

pub(crate) fn write(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

pub(crate) fn read(dir: &Path, relative: &str) -> String {
    fs::read_to_string(dir.join(relative)).unwrap()
}

pub(crate) fn rewrite_later(dir: &Path, relative: &str) {
    let content = fs::read(dir.join(relative)).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(dir.join(relative), content).unwrap();
}

#[cfg(unix)]
fn executable(dir: &Path, name: &str, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(dir, name, content);
    fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
pub(crate) fn lfs_folders(temporary: &Path) -> usize {
    fs::read_dir(temporary)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with("crewdeck-lfs-")
        })
        .count()
}

#[cfg(unix)]
const GIT_LFS: &str = r#"#!/usr/bin/perl
use strict;
binmode STDIN;
binmode STDOUT;
$| = 1;

sub get {
    read(STDIN, my $size, 4) == 4 or exit 0;
    return undef if hex($size) == 0;
    read(STDIN, my $data, hex($size) - 4);
    return $data;
}

sub list {
    my @lines;
    while (defined(my $line = get())) {
        chomp $line;
        push @lines, $line;
    }
    return @lines;
}

sub put { print sprintf('%04x', 4 + length $_) . $_ for @_ }

sub convert {
    my ($command, $name, $text) = @_;
    if ($command eq 'smudge') {
        return $text =~ /^pointer (\w*)$/ ? pack('H*', $1) : $text;
    }
    sleep 5 if $text =~ /^wait/;
    $text = substr($text, 0, 1024) if -e $name && (stat $name)[7] <= 1024;
    return 'pointer ' . unpack('H*', $text) . "\n";
}

if ($ARGV[0] ne 'filter-process') {
    local $/;
    my $text = <STDIN>;
    print convert($ARGV[0], $ARGV[-1], defined $text ? $text : '');
    exit 0;
}
list();
put("git-filter-server\n", "version=2\n");
print '0000';
list();
put("capability=clean\n", "capability=smudge\n");
print '0000';
while (1) {
    my %request = map { split /=/, $_, 2 } list();
    my $text = '';
    while (defined(my $part = get())) { $text .= $part }
    my $result = convert($request{command}, $request{pathname}, $text);
    put("status=success\n");
    print '0000';
    put($1) while $result =~ /(.{1,65000})/gs;
    print '00000000';
}
"#;

#[cfg(unix)]
pub(crate) fn with_git_lfs(test: &str) -> bool {
    const INSIDE: &str = "CREWDECK_TEST_WITH_LFS";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let tools = tempfile::tempdir().unwrap();
    executable(tools.path(), "git-lfs", GIT_LFS);
    let temporary = tools.path().join("temporary");
    fs::create_dir(&temporary).unwrap();
    let mut path = vec![tools.path().to_path_buf()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("TMPDIR", &temporary)
        .env(INSIDE, "yes")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}{errors}");
    assert!(text.contains("1 passed"), "{text}{errors}");
    assert_eq!(lfs_folders(&temporary), 0);
    false
}

#[cfg(unix)]
pub(crate) fn use_git_lfs(fixture: &Fixture) {
    for (key, command) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.required", "true"),
    ] {
        git(&fixture.repo, &["config", key, command]);
    }
}

#[cfg(unix)]
pub(crate) async fn ends(pid: &str) {
    let is_running = || {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        !state.is_empty() && !state.starts_with('Z')
    };
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while is_running() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    assert!(ended.await.is_ok(), "{pid} still runs");
}

#[cfg(unix)]
pub(crate) async fn written_pid(started: &Path) -> String {
    loop {
        match fs::read_to_string(started) {
            Ok(pid) if pid.ends_with('\n') => return pid.trim().to_owned(),
            _ => tokio::time::sleep(Duration::from_millis(5)).await,
        }
    }
}

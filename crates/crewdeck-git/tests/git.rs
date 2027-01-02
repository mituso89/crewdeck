#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crewdeck_git::{
    ChangedFile, DiffLimits, DiscardUncommitted, Error, Git, RemoteBranch, RemoteStart,
    SyncOutcome, TaskWorktree,
};
use crewdeck_types::{DiffLineKind, FileChange, MergeFileDiff, SavedStart, TaskId};
use tempfile::TempDir;

macro_rules! argv {
    ($($arg:expr),* $(,)?) => {{
        let mut args = Vec::<OsString>::new();
        $(args.push(($arg).into());)*
        args
    }};
}

struct Fixture {
    _temp: TempDir,
    repo: PathBuf,
    worktrees: PathBuf,
    git: Git,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo with spaces");
        let worktrees = temp.path().join("crewdeck worktrees");
        fs::create_dir(&repo).unwrap();
        git(
            temp.path(),
            &argv!["init", "-q", "-b", "main", repo.clone()],
        );
        git(&repo, &argv!["config", "user.name", "crewdeck test"]);
        git(
            &repo,
            &argv!["config", "user.email", "crewdeck@example.test"],
        );
        git(&repo, &argv!["config", "core.autocrlf", "false"]);
        fs::write(repo.join("initial.txt"), "initial\n").unwrap();
        git(&repo, &argv!["add", "initial.txt"]);
        git(&repo, &argv!["commit", "-q", "-m", "initial"]);
        Self {
            _temp: temp,
            git: Git::new(repo.clone(), worktrees.clone()),
            repo,
            worktrees,
        }
    }

    fn head(&self) -> String {
        git(&self.repo, &argv!["rev-parse", "HEAD"])
    }

    fn commit_file(&self, dir: &Path, relative: &str, content: &str, message: &str) -> String {
        write_file(dir, relative, content);
        git(dir, &argv!["add", "--", relative.to_owned()]);
        git(dir, &argv!["commit", "-q", "-m", message.to_owned()]);
        git(dir, &argv!["rev-parse", "HEAD"])
    }

    fn commit_all(&self, dir: &Path, message: &str) -> String {
        git(dir, &argv!["add", "-A"]);
        git(dir, &argv!["commit", "-q", "-m", message.to_owned()]);
        git(dir, &argv!["rev-parse", "HEAD"])
    }

    fn ref_value(&self, reference: &str) -> String {
        git(&self.repo, &argv!["rev-parse", reference.to_owned()])
    }

    fn branch_exists(&self, branch: &str) -> bool {
        git_status(
            &self.repo,
            &argv![
                "show-ref",
                "--verify",
                "--quiet",
                format!("refs/heads/{branch}"),
            ],
        )
    }

    fn marker_exists(&self, task: TaskId) -> bool {
        git_status(
            &self.repo,
            &argv!["symbolic-ref", "-q", format!("refs/crewdeck/tasks/{task}")],
        )
    }

    fn base_recorded(&self, task: TaskId) -> bool {
        git_status(
            &self.repo,
            &argv![
                "config",
                "--get-regexp",
                format!("^branch\\.crewdeck/(task|work)/{task}[/.]"),
            ],
        )
    }

    fn install_hook(&self, name: &str, body: &str) {
        let hooks = self.repo.join(".git").join("hooks");
        git(
            &self.repo,
            &argv!["config", "core.hooksPath", hooks.clone()],
        );
        let hook = hooks.join(name);
        fs::create_dir_all(&hooks).unwrap();
        fs::write(&hook, format!("#!/bin/sh\n{body}")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn crewdeck_refs(&self) -> String {
        git(
            &self.repo,
            &argv!["for-each-ref", "refs/crewdeck/", "refs/heads/crewdeck/"],
        )
    }
}

fn write_file(dir: &Path, relative: &str, content: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn create_submodule_repo(root: &Path) -> PathBuf {
    let repo = root.join("submodule repo");
    git(root, &argv!["init", "-q", "-b", "main", repo.clone()]);
    git(&repo, &argv!["config", "user.name", "crewdeck test"]);
    git(
        &repo,
        &argv!["config", "user.email", "crewdeck@example.test"],
    );
    write_file(&repo, "dependency.txt", "dependency\n");
    git(&repo, &argv!["add", "dependency.txt"]);
    git(&repo, &argv!["commit", "-q", "-m", "dependency"]);
    repo
}

fn add_submodule(worktree: &Path, submodule_repo: &Path) {
    git(
        worktree,
        &argv![
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            submodule_repo.to_path_buf(),
            "dep",
        ],
    );
    git(
        worktree,
        &argv![
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--recursive",
        ],
    );
}

fn git_command(dir: &Path, args: &[OsString]) -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command.current_dir(dir).args(args);
    command
}

fn git(dir: &Path, args: &[OsString]) -> String {
    let output = git_command(dir, args).output().unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed in {}: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn git_status(dir: &Path, args: &[OsString]) -> bool {
    git_command(dir, args).output().unwrap().status.success()
}

#[tokio::test]
async fn sensitive_files_finds_a_tracked_env_file_but_not_an_env_template() {
    let fixture = Fixture::new();
    fixture.commit_file(&fixture.repo, ".env.example", "TOKEN=\n", "env example");
    fixture.commit_file(&fixture.repo, ".env.test", "TOKEN=\n", "env test");

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join(".env.test")]);
}

#[tokio::test]
async fn sensitive_files_finds_a_nested_untracked_env_file() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "sub/.env", "TOKEN=secret\n");

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join("sub/.env")]);
}

#[tokio::test]
async fn sensitive_files_finds_a_gitignored_env_file() {
    let fixture = Fixture::new();
    fixture.commit_file(
        &fixture.repo,
        ".gitignore",
        ".env.local\n",
        "ignore env local",
    );
    write_file(&fixture.repo, ".env.local", "TOKEN=secret\n");

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join(".env.local")]);
}

#[tokio::test]
async fn sensitive_files_finds_an_env_file_inside_a_nested_git_repository() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "nested/.env", "TOKEN=secret\n");
    git(
        &fixture.repo.join("nested"),
        &[OsString::from("init"), OsString::from("-q")],
    );

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join("nested/.env")]);
}

#[test]
fn is_env_file_name_matches_env_names_behind_a_stream_suffix() {
    for name in [
        ".env",
        ".env.",
        ".env.exampl",
        ".env.examples",
        ".env.example.local",
        "sub/.env.local",
        ".env::$DATA",
        ".env.local:stream",
        "sub/.ENV:stream",
    ] {
        assert!(crewdeck_git::is_env_file_name(Path::new(name)), "{name}");
    }
    for name in [
        "env.txt",
        ".envx",
        "notes.txt:stream",
        ".envx:stream",
        "dev.env",
        ".env.example",
        "sub/.env.sample",
        ".env.template",
    ] {
        assert!(!crewdeck_git::is_env_file_name(Path::new(name)), "{name}");
    }
}

#[test]
fn package_credential_file_names_match_behind_a_stream_suffix() {
    for name in [
        ".npmrc",
        "sub/.yarnrc.yml",
        ".pypirc",
        ".netrc",
        ".git-credentials",
        "sub/.NPMRC:stream",
    ] {
        assert!(
            crewdeck_git::is_package_credential_file_name(Path::new(name)),
            "{name}"
        );
    }
    for name in ["npmrc", ".yarnrc", ".netrc.txt", "notes.txt:stream"] {
        assert!(
            !crewdeck_git::is_package_credential_file_name(Path::new(name)),
            "{name}"
        );
    }
}

#[test]
fn private_key_file_names_match_and_public_ones_do_not() {
    for name in [
        "id_rsa",
        "keys/id_ed25519",
        "id_ecdsa_sk",
        "server.pem",
        "certs/SERVER.KEY",
        "putty.ppk",
        "AuthKey.p8",
        "sign.p12",
        "sign.pfx",
        "server.key:stream",
    ] {
        assert!(
            crewdeck_git::is_private_key_file_name(Path::new(name))
                && crewdeck_git::is_secret_file_name(Path::new(name)),
            "{name}"
        );
    }
    for name in [
        "id_ed25519.pub",
        "server.crt",
        "key",
        "keyboard.ts",
        "pem.rs",
        "monkey",
        "notes.key.md",
    ] {
        assert!(
            !crewdeck_git::is_secret_file_name(Path::new(name)),
            "{name}"
        );
    }
}

#[tokio::test]
async fn sensitive_files_leaves_key_names_out_so_that_searches_in_packages_need_no_card() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "node_modules/tls/test.pem", "key\n");
    write_file(&fixture.repo, "node_modules/tls/.npmrc", "a=b\n");

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join("node_modules/tls/.npmrc")]);
}

#[tokio::test]
async fn sensitive_files_finds_package_credential_files() {
    let fixture = Fixture::new();
    write_file(
        &fixture.repo,
        ".npmrc",
        "registry=https://example.invalid\n",
    );
    write_file(&fixture.repo, "sub/.yarnrc.yml", "npmRegistryServer: x\n");
    write_file(&fixture.repo, "sub/notes.txt", "notes\n");
    let mut expected = vec![
        fixture.repo.join(".npmrc"),
        fixture.repo.join("sub/.yarnrc.yml"),
    ];
    expected.sort();

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, expected);
}

#[test]
fn has_stream_suffix_only_looks_at_the_final_component() {
    assert!(crewdeck_git::has_stream_suffix(Path::new(".env::$DATA")));
    assert!(crewdeck_git::has_stream_suffix(Path::new(
        "notes.txt:stream"
    )));
    assert!(!crewdeck_git::has_stream_suffix(Path::new(".env")));
    assert!(!crewdeck_git::has_stream_suffix(Path::new("src/main.rs")));
    assert!(!crewdeck_git::has_stream_suffix(Path::new(
        "dir:stream/file.txt"
    )));
}

#[tokio::test]
async fn sensitive_files_matches_env_names_case_insensitively() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".ENV", "TOKEN=secret\n");

    let files = crewdeck_git::sensitive_files(&fixture.repo)
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join(".ENV")]);
}

#[tokio::test]
async fn sensitive_files_in_a_subdirectory_only_lists_files_below_it() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".env.local", "TOKEN=\n");
    write_file(&fixture.repo, "sub/.env", "TOKEN=secret\n");

    let files = crewdeck_git::sensitive_files(&fixture.repo.join("sub"))
        .await
        .unwrap()
        .files;

    assert_eq!(files, vec![fixture.repo.join("sub").join(".env")]);
}

#[tokio::test]
async fn sensitive_files_finds_sensitive_files_in_dependency_and_build_directories() {
    let fixture = Fixture::new();
    let mut expected = Vec::new();
    for directory in [
        "target",
        "node_modules",
        ".venv",
        "venv",
        "__pycache__",
        "dist",
        "build",
        ".next",
        "vendor",
    ] {
        write_file(
            &fixture.repo,
            &format!("{directory}/.env"),
            "TOKEN=secret\n",
        );
        expected.push(fixture.repo.join(directory).join(".env"));
    }
    write_file(&fixture.repo, "src/.env", "TOKEN=secret\n");
    expected.push(fixture.repo.join("src/.env"));
    expected.sort();

    let scan = crewdeck_git::sensitive_files(&fixture.repo).await.unwrap();

    assert_eq!(scan.files, expected);
    assert!(!scan.truncated);
}

#[tokio::test]
async fn sensitive_files_reports_truncation_at_the_entry_budget() {
    let fixture = Fixture::new();
    let seed = fixture.repo.join("seed");
    fs::write(&seed, "").unwrap();
    for index in 0..20_000 {
        let path = fixture.repo.join(format!("entry-{index}"));
        if fs::hard_link(&seed, &path).is_err() {
            fs::write(&path, "").unwrap();
        }
    }

    let scan = crewdeck_git::sensitive_files(&fixture.repo).await.unwrap();

    assert!(scan.truncated);
}

#[tokio::test]
async fn creates_a_marked_worktree_on_a_task_branch_from_the_base() {
    let fixture = Fixture::new();
    let base_head = fixture.head();
    let task = TaskId::new();

    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();

    assert_eq!(worktree.task_id, task);
    assert_eq!(worktree.path, fixture.worktrees.join(task.to_string()));
    assert!(worktree.path.starts_with(&fixture.worktrees));
    assert_eq!(worktree.branch, format!("crewdeck/task/{task}"));
    assert_eq!(worktree.base, "main");
    assert!(worktree.path.join("initial.txt").is_file());
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), base_head);
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["symbolic-ref", format!("refs/crewdeck/tasks/{task}")],
        ),
        format!("refs/heads/crewdeck/work/{task}/task")
    );
    assert!(!fixture.branch_exists(&worktree.branch));
    assert_eq!(
        git(
            &fixture.repo,
            &argv![
                "config",
                "--get",
                format!("branch.crewdeck/work/{task}/task.crewdeck-base"),
            ],
        ),
        "main"
    );
    assert_eq!(fixture.git.open_worktree(task).await.unwrap(), worktree);

    let duplicate = fixture.git.create_worktree(task, "main").await.unwrap_err();
    assert!(matches!(duplicate, Error::AlreadyExists(id) if id == task));
}

#[tokio::test]
async fn inspect_reports_dirty_files_ahead_count_and_landed_state() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();

    let clean = fixture.git.inspect(&worktree).await.unwrap();
    assert!(clean.dirty_files.is_empty());
    assert_eq!(clean.ahead_of_base, 0);
    assert!(clean.landed);

    write_file(&worktree.path, "initial.txt", "modified\n");
    write_file(&worktree.path, "new file.txt", "new\n");
    write_file(&worktree.path, "staged.txt", "staged\n");
    git(&worktree.path, &argv!["add", "staged.txt"]);

    let dirty = fixture.git.inspect(&worktree).await.unwrap();
    assert_eq!(dirty.dirty_files.len(), 3, "{dirty:?}");
    let modified = dirty
        .dirty_files
        .iter()
        .find(|file| file.path == "initial.txt")
        .unwrap();
    assert_eq!(
        (modified.index_status, modified.worktree_status),
        (' ', 'M')
    );
    let untracked = dirty
        .dirty_files
        .iter()
        .find(|file| file.path == "new file.txt")
        .unwrap();
    assert_eq!(
        (untracked.index_status, untracked.worktree_status),
        ('?', '?')
    );
    let staged = dirty
        .dirty_files
        .iter()
        .find(|file| file.path == "staged.txt")
        .unwrap();
    assert_eq!((staged.index_status, staged.worktree_status), ('A', ' '));

    let head = fixture.commit_all(&worktree.path, "task work");
    let committed = fixture.git.inspect(&worktree).await.unwrap();
    assert!(committed.dirty_files.is_empty());
    assert_eq!(committed.ahead_of_base, 1);
    assert!(!committed.landed);
    assert_eq!(committed.head, head);
}

#[tokio::test]
async fn review_material_contains_the_diff_log_and_files_without_running_external_diff() {
    let fixture = Fixture::new();
    let base = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature work");
    git(
        &fixture.repo,
        &argv!["config", "diff.external", "echo EXTERNAL_DIFF_RAN"],
    );

    let material = fixture
        .git
        .review_material(&worktree.path, &base, &head, "review-material")
        .await
        .unwrap();

    assert_eq!(material.files.len(), 1);
    assert_eq!(material.files[0].path, "feature.txt");
    assert_eq!(material.files[0].added, Some(1));
    assert_eq!(material.files[0].deleted, Some(0));
    assert!(
        material
            .diff
            .contains("diff --git a/feature.txt b/feature.txt"),
        "{}",
        material.diff
    );
    assert!(material.diff.contains("+feature\n"), "{}", material.diff);
    assert!(
        !material.diff.contains("EXTERNAL_DIFF_RAN"),
        "{}",
        material.diff
    );
    assert!(material.log.contains("feature work"), "{}", material.log);
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

#[tokio::test]
async fn review_checkout_does_not_run_repository_hooks_or_smudge_filters() {
    let fixture = Fixture::new();
    let hook_marker = fixture.repo.join("post-checkout-ran");
    let filter_marker = fixture.repo.join("smudge-ran");
    let hooks = fixture.repo.join("committed-hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
        hooks.join("post-checkout"),
        format!("#!/bin/sh\necho hook > {}\n", shell_quote(&hook_marker)),
    )
    .unwrap();
    write_file(
        &fixture.repo,
        "filter.sh",
        &format!(
            "#!/bin/sh\necho filter > {}\nprintf 'smudged\\n'\n",
            shell_quote(&filter_marker)
        ),
    );
    write_file(
        &fixture.repo,
        ".gitattributes",
        "filtered.txt filter=evil\n",
    );
    write_file(&fixture.repo, "filtered.txt", "original\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for script in [hooks.join("post-checkout"), fixture.repo.join("filter.sh")] {
            let mut permissions = fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(script, permissions).unwrap();
        }
    }
    git(&fixture.repo, &argv!["add", "-A"]);
    git(
        &fixture.repo,
        &argv![
            "update-index",
            "--chmod=+x",
            "committed-hooks/post-checkout",
            "filter.sh",
        ],
    );
    git(
        &fixture.repo,
        &argv!["commit", "-q", "-m", "add review execution traps"],
    );
    let head = git(&fixture.repo, &argv!["rev-parse", "HEAD"]);
    git(
        &fixture.repo,
        &argv!["config", "core.hooksPath", hooks.clone()],
    );
    git(
        &fixture.repo,
        &argv![
            "config",
            "filter.evil.smudge",
            fixture.repo.join("filter.sh"),
        ],
    );

    let checkout = fixture
        .git
        .create_review_checkout("review-safe", &head)
        .await
        .unwrap();

    assert_eq!(git(&checkout, &argv!["rev-parse", "HEAD"]), head);
    assert!(!hook_marker.exists(), "the post-checkout hook ran");
    assert!(!filter_marker.exists(), "the smudge filter ran");
    assert_eq!(
        fs::read_to_string(checkout.join("filtered.txt")).unwrap(),
        "original\n"
    );
}

#[tokio::test]
async fn large_review_diffs_are_spooled_complete_while_the_inline_copy_is_bounded() {
    let fixture = Fixture::new();
    let base = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let mut content = "x".repeat(crewdeck_git::REVIEW_DIFF_INLINE_CAP + 4096);
    content.push_str("\nend-marker\n");
    let head = fixture.commit_file(&worktree.path, "large.txt", &content, "large change");

    let material = fixture
        .git
        .review_material(&worktree.path, &base, &head, "review-large")
        .await
        .unwrap();

    assert!(material.diff_truncated);
    assert!(material.diff.len() <= crewdeck_git::REVIEW_DIFF_INLINE_CAP);
    assert!(!material.diff.contains("end-marker"));
    let full = fs::read_to_string(&material.diff_path).unwrap();
    assert!(full.len() > crewdeck_git::REVIEW_DIFF_INLINE_CAP);
    assert!(
        full.contains("+end-marker\n"),
        "the spooled diff is incomplete"
    );
    assert_eq!(
        material.diff_path,
        fixture.worktrees.join("reviews").join("review-large.diff")
    );
    let checkout = fixture
        .git
        .create_review_checkout("review-large", &head)
        .await
        .unwrap();
    fixture.git.remove_review_checkout(&checkout).await.unwrap();
    assert!(
        !material.diff_path.exists(),
        "the diff was not removed with the checkout"
    );
}

#[tokio::test]
async fn review_material_reports_per_file_counts_and_rename_paths() {
    let fixture = Fixture::new();
    let base = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(&worktree.path, &argv!["mv", "initial.txt", "renamed.txt"]);
    write_file(&worktree.path, "new.txt", "one\ntwo\n");
    git(&worktree.path, &argv!["add", "new.txt"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "-m", "rename and add"],
    );
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    let material = fixture
        .git
        .review_material(&worktree.path, &base, &head, "review-counts")
        .await
        .unwrap();

    let rename = material
        .files
        .iter()
        .find(|file| file.path == "initial.txt => renamed.txt")
        .unwrap();
    assert_eq!((rename.added, rename.deleted), (Some(0), Some(0)));
    let added = material
        .files
        .iter()
        .find(|file| file.path == "new.txt")
        .unwrap();
    assert_eq!((added.added, added.deleted), (Some(2), Some(0)));
}

#[tokio::test]
async fn land_fast_forwards_the_checked_out_base() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    let base_before = fixture.ref_value("refs/heads/main");

    let report = fixture.git.land(&worktree).await.unwrap();

    assert!(!report.already_landed);
    assert_eq!(report.base_before, base_before);
    assert_eq!(report.base_after, head);
    assert_eq!(fixture.ref_value("refs/heads/main"), head);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("feature.txt")).unwrap(),
        "feature\n"
    );
    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    assert!(inspection.landed);
    assert_eq!(inspection.ahead_of_base, 0);

    let again = fixture.git.land(&worktree).await.unwrap();
    assert!(again.already_landed);
    assert_eq!(again.base_before, head);
    assert_eq!(again.base_after, head);
}

#[tokio::test]
async fn land_accepts_a_descendant_target_head_created_by_the_post_merge_hook() {
    let fixture = Fixture::new();
    fixture.install_hook(
        "post-merge",
        "head=$(git rev-parse HEAD)\nextra=$(git commit-tree \"$head^{tree}\" -p \"$head\" -m post-merge)\ngit update-ref \"$(git symbolic-ref HEAD)\" \"$extra\" \"$head\"\n",
    );
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");

    let report = fixture.git.land(&worktree).await.unwrap();

    assert!(!report.already_landed);
    assert_ne!(report.base_after, head);
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["rev-parse", format!("{}^", report.base_after)],
        ),
        head
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), report.base_after);
    assert!(git_status(
        &fixture.repo,
        &argv![
            "merge-base",
            "--is-ancestor",
            head,
            "refs/heads/main".to_owned(),
        ],
    ));
}

#[tokio::test]
async fn land_and_discard_refuse_registered_submodules_before_changing_anything() {
    let fixture = Fixture::new();
    let submodule_temp = tempfile::tempdir().unwrap();
    let submodule_repo = create_submodule_repo(submodule_temp.path());
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    add_submodule(&worktree.path, &submodule_repo);
    let head = fixture.commit_all(&worktree.path, "add dependency");
    let base_before = fixture.ref_value("refs/heads/main");

    let error = fixture.git.land(&worktree).await.unwrap_err();

    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), base_before);
    assert_eq!(
        fixture.ref_value(&format!("refs/heads/{}", worktree.local_branch())),
        head
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.marker_exists(task));
    assert!(!git_status(
        &fixture.repo,
        &argv![
            "show-ref",
            "--verify",
            "--quiet",
            format!("refs/crewdeck/kept/{task}"),
        ],
    ));

    let error = fixture.git.validate_discard(task, &head).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );

    git(
        &worktree.path,
        &argv!["submodule", "deinit", "-q", "-f", "dep"],
    );
    let error = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), base_before);
    assert_eq!(
        fixture.ref_value(&format!("refs/heads/{}", worktree.local_branch())),
        head
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
    assert!(fixture.marker_exists(task));
    assert!(!git_status(
        &fixture.repo,
        &argv![
            "show-ref",
            "--verify",
            "--quiet",
            format!("refs/crewdeck/kept/{task}"),
        ],
    ));
}

#[tokio::test]
async fn land_and_discard_refuse_a_cached_submodule_declared_in_gitmodules() {
    let fixture = Fixture::new();
    let submodule_temp = tempfile::tempdir().unwrap();
    let submodule_repo = create_submodule_repo(submodule_temp.path());
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    add_submodule(&worktree.path, &submodule_repo);
    fixture.commit_all(&worktree.path, "add dependency");
    git(&worktree.path, &argv!["rm", "-q", "--cached", "dep"]);
    write_file(&worktree.path, ".gitignore", "dep/\n");
    git(&worktree.path, &argv!["add", ".gitignore"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "-m", "stop tracking the dependency"],
    );
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    let error = fixture.git.inspect(&worktree).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture.git.land(&worktree).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture.git.validate_discard(task, &head).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    assert!(worktree.path.join("dep").join(".git").is_file());
    assert!(worktree.path.is_dir());
}

#[tokio::test]
async fn land_and_discard_refuse_an_initialized_submodule_without_gitmodules() {
    let fixture = Fixture::new();
    let submodule_temp = tempfile::tempdir().unwrap();
    let submodule_repo = create_submodule_repo(submodule_temp.path());
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    add_submodule(&worktree.path, &submodule_repo);
    fixture.commit_all(&worktree.path, "add dependency");
    git(&worktree.path, &argv!["rm", "-q", "--cached", "dep"]);
    git(&worktree.path, &argv!["rm", "-q", ".gitmodules"]);
    write_file(&worktree.path, ".gitignore", "dep/\n");
    git(&worktree.path, &argv!["add", ".gitignore"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "-m", "remove the dependency declaration"],
    );
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    let error = fixture.git.inspect(&worktree).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture.git.land(&worktree).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture.git.validate_discard(task, &head).await.unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    let error = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::SubmodulesUnsupported { task_id } if task_id == task),
        "{error}"
    );
    assert!(worktree.path.join("dep").join(".git").is_file());
    assert!(worktree.path.is_dir());
}

#[tokio::test]
async fn a_module_cache_left_by_a_removed_submodule_does_not_block_a_clean_task() {
    let fixture = Fixture::new();
    let submodule_temp = tempfile::tempdir().unwrap();
    let submodule_repo = create_submodule_repo(submodule_temp.path());
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    add_submodule(&worktree.path, &submodule_repo);
    git(&worktree.path, &argv!["reset", "--hard", "HEAD"]);
    fs::remove_dir_all(worktree.path.join("dep")).unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");

    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    assert_eq!(inspection.head, head);
    fixture.git.validate_discard(task, &head).await.unwrap();
    let landed = fixture.git.land(&worktree).await.unwrap();
    assert!(!landed.already_landed);
    let discarded = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();
    assert_eq!(discarded.kept.head, head);
    assert!(!worktree.path.exists());
}

#[tokio::test]
async fn land_and_discard_refuse_an_embedded_repository_before_changing_anything() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let dep = worktree.path.join("dep");
    git(
        &worktree.path,
        &argv!["init", "-q", "-b", "main", dep.clone()],
    );
    git(&dep, &argv!["config", "user.name", "crewdeck test"]);
    git(
        &dep,
        &argv!["config", "user.email", "crewdeck@example.test"],
    );
    write_file(&dep, "work.txt", "unrecoverable if deleted\n");
    git(&dep, &argv!["add", "work.txt"]);
    git(&dep, &argv!["commit", "-q", "-m", "embedded work"]);
    let base_before = fixture.ref_value("refs/heads/main");
    let branch_before = git(&worktree.path, &argv!["rev-parse", "HEAD"]);

    let error = fixture.git.land(&worktree).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::EmbeddedRepositoryUnsupported { task_id, ref path }
                if task_id == task && path == "dep"
        ),
        "{error}"
    );

    let error = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::EmbeddedRepositoryUnsupported { task_id, ref path }
                if task_id == task && path == "dep"
        ),
        "{error}"
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), base_before);
    assert_eq!(
        fixture.ref_value(&format!("refs/heads/{}", worktree.local_branch())),
        branch_before
    );
    assert!(worktree.path.is_dir());
    assert!(dep.join(".git").is_dir());
    assert_eq!(
        fs::read_to_string(dep.join("work.txt")).unwrap(),
        "unrecoverable if deleted\n"
    );
    assert!(fixture.branch_exists(&worktree.local_branch()));
    assert!(fixture.marker_exists(task));
    assert!(!git_status(
        &fixture.repo,
        &argv![
            "show-ref",
            "--verify",
            "--quiet",
            format!("refs/crewdeck/kept/{task}"),
        ],
    ));
}

#[tokio::test]
async fn inspect_refuses_an_embedded_repository_before_reporting_dirty_files() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    let dep = worktree.path.join("dep");
    git(
        &worktree.path,
        &argv!["init", "-q", "-b", "main", dep.clone()],
    );
    write_file(&dep, "work.txt", "uncommitted in the outer worktree\n");

    let error = fixture.git.inspect(&worktree).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::EmbeddedRepositoryUnsupported { task_id, ref path }
                if task_id == task && path == "dep"
        ),
        "{error}"
    );
}

#[tokio::test]
async fn inspect_refuses_an_embedded_repository_when_the_outer_index_tracks_its_files() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(
        &worktree.path,
        "dep/work.txt",
        "tracked in the outer worktree\n",
        "track dep file",
    );
    git(
        &worktree.path,
        &argv!["init", "-q", "-b", "main", worktree.path.join("dep")],
    );

    let error = fixture.git.inspect(&worktree).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::EmbeddedRepositoryUnsupported { task_id, ref path }
                if task_id == task && path == "dep"
        ),
        "{error}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn embedded_repository_scan_does_not_read_ignored_directories() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(
        &worktree.path,
        ".gitignore",
        "ignored/\n",
        "ignore build tree",
    );
    let ignored = worktree.path.join("ignored");
    fs::create_dir(&ignored).unwrap();
    write_file(&ignored, "output.txt", "build output\n");
    fs::set_permissions(&ignored, fs::Permissions::from_mode(0o0)).unwrap();

    let result = fixture.git.inspect(&worktree).await;
    fs::set_permissions(&ignored, fs::Permissions::from_mode(0o755)).unwrap();

    let inspection = result.unwrap();
    assert_eq!(inspection.ahead_of_base, 1);
    assert!(inspection.dirty_files.is_empty());
}

#[tokio::test]
async fn discard_removes_an_ignored_embedded_repository_with_the_worktree() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, ".gitignore", "dep/\n", "ignore dep");
    let dep = worktree.path.join("dep");
    git(
        &worktree.path,
        &argv!["init", "-q", "-b", "main", dep.clone()],
    );
    write_file(&dep, "work.txt", "ignored\n");

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();

    assert!(!worktree.path.exists());
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        report.kept.head
    );
}

#[tokio::test]
async fn land_fast_forwards_a_base_that_is_not_checked_out() {
    let fixture = Fixture::new();
    git(&fixture.repo, &argv!["checkout", "-q", "-b", "other"]);
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");

    let report = fixture.git.land(&worktree).await.unwrap();

    assert_eq!(report.base_after, head);
    assert_eq!(fixture.ref_value("refs/heads/main"), head);
    assert_eq!(
        git(&fixture.repo, &argv!["branch", "--show-current"]),
        "other"
    );
    assert!(!fixture.repo.join("feature.txt").exists());
}

#[tokio::test]
async fn land_refuses_a_diverged_base_without_changing_either_ref() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&fixture.repo, "base.txt", "base\n", "base moved");
    let base_before = fixture.ref_value("refs/heads/main");
    fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    assert_eq!(inspection.ahead_of_base, 1);
    assert!(!inspection.landed);

    let err = fixture.git.land(&worktree).await.unwrap_err();

    assert!(
        matches!(
            err,
            Error::NotFastForward { ref base, ref branch }
                if base == "main" && branch == &worktree.branch
        ),
        "{err}"
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), base_before);
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), head);
}

#[tokio::test]
async fn discard_refuses_uncommitted_changes_until_they_are_explicitly_discarded() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let base = fixture.head();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    write_file(&worktree.path, "initial.txt", "dirty\n");
    write_file(&worktree.path, "untracked.txt", "untracked\n");

    let err = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();

    assert!(
        matches!(
            err,
            Error::WorktreeDirty { task_id, ref files }
                if task_id == task && files.len() == 2
        ),
        "{err}"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
    assert!(fixture.marker_exists(task));

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();
    let kept = format!("refs/crewdeck/kept/{task}");
    assert_eq!(report.kept.reference, kept);
    assert_eq!(fixture.ref_value(&kept), report.kept.head);
    assert_ne!(report.kept.head, base);
    assert_eq!(
        git(&fixture.repo, &argv!["rev-parse", format!("{kept}^")]),
        base
    );
    assert_eq!(
        git(&fixture.repo, &argv!["show", format!("{kept}:initial.txt")]),
        "dirty"
    );
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["show", format!("{kept}:untracked.txt")]
        ),
        "untracked"
    );
    assert_eq!(fixture.head(), base);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("initial.txt")).unwrap(),
        "initial\n"
    );
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
}

#[tokio::test]
async fn discard_keeps_nonignored_changes_but_not_ignored_files() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(
        &worktree.path,
        ".gitignore",
        "generated.txt\n",
        "ignore generated files",
    );
    write_file(&worktree.path, "notes.txt", "keep me\n");
    write_file(&worktree.path, "generated.txt", "not recoverable\n");

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();

    let snapshot = report.kept.head;
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["show", format!("{snapshot}:notes.txt")]
        ),
        "keep me"
    );
    assert!(!git_status(
        &fixture.repo,
        &argv!["show", format!("{snapshot}:generated.txt")],
    ));
    assert!(!worktree.path.exists());
}

#[tokio::test]
async fn discard_keeps_the_exact_head_of_unlanded_commits() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();

    let kept = report.kept;
    assert_eq!(kept.reference, format!("refs/crewdeck/kept/{task}"));
    assert_eq!(kept.head, head);
    assert_eq!(fixture.ref_value(&kept.reference), head);
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
    git(
        &fixture.repo,
        &argv!["cat-file", "-e", format!("{head}^{{commit}}")],
    );
}

#[tokio::test]
async fn a_task_with_kept_work_cannot_be_created_again() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let first = fixture.git.create_worktree(task, "main").await.unwrap();
    let first_head = fixture.commit_file(&first.path, "first.txt", "first\n", "first");
    fixture
        .git
        .discard(&first, DiscardUncommitted::No)
        .await
        .unwrap();

    let err = fixture.git.create_worktree(task, "main").await.unwrap_err();

    assert!(
        matches!(
            err,
            Error::KeptWorkExists { task_id, ref reference }
                if task_id == task && reference == &format!("refs/crewdeck/kept/{task}")
        ),
        "{err}"
    );
    assert!(!first.path.exists());
    assert!(!fixture.branch_exists(&first.local_branch()));
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        first_head
    );
}

#[tokio::test]
async fn discard_never_deletes_a_branch_that_moved_after_inspection() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let inspected = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    fixture.install_hook(
        "reference-transaction",
        &format!(
            "[ \"$1\" = committed ] || exit 0\n\
             grep -q ' refs/crewdeck/kept/{task}$' || exit 0\n\
             late=$(git commit-tree -p {inspected} -m late {inspected}^{{tree}})\n\
             git update-ref refs/heads/{branch} \"$late\" {inspected}\n",
            branch = worktree.local_branch(),
        ),
    );

    let err = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();

    assert!(matches!(err, Error::CleanupIncomplete { .. }), "{err}");
    let late = fixture.ref_value(&format!("refs/heads/{}", worktree.local_branch()));
    assert_ne!(late, inspected);
    assert_eq!(
        git(&fixture.repo, &argv!["rev-parse", format!("{late}^")]),
        inspected
    );
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        inspected
    );
}

const REDIRECTED_CHILD: &str = "CREWDECK_GIT_TEST_REDIRECTED_CHILD";

#[tokio::test]
async fn inherited_repository_variables_do_not_redirect_git() {
    if std::env::var_os(REDIRECTED_CHILD).is_some() {
        let fixture = Fixture::new();
        let task = TaskId::new();
        let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
        let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
        fixture.git.land(&worktree).await.unwrap();
        assert_eq!(fixture.ref_value("refs/heads/main"), head);
        fixture
            .git
            .discard(&worktree, DiscardUncommitted::No)
            .await
            .unwrap();
        assert_eq!(
            fixture.crewdeck_refs(),
            format!("{head} commit\trefs/crewdeck/kept/{task}")
        );
        assert!(!fixture.base_recorded(task));
        return;
    }
    let decoy = Fixture::new();
    let decoy_head = decoy.head();

    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "inherited_repository_variables_do_not_redirect_git",
            "--test-threads=1",
        ])
        .env(REDIRECTED_CHILD, "1")
        .env("GIT_DIR", decoy.repo.join(".git"))
        .env("GIT_WORK_TREE", &decoy.repo)
        .env("GIT_INDEX_FILE", decoy.repo.join(".git/index"))
        .env("GIT_COMMON_DIR", decoy.repo.join(".git"))
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert_eq!(decoy.head(), decoy_head);
    assert_eq!(decoy.crewdeck_refs(), "");
    assert!(!decoy.worktrees.exists());
}

#[tokio::test]
async fn discard_keeps_the_head_of_a_branch_that_already_landed() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    fixture.git.land(&worktree).await.unwrap();

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(report.kept.reference, format!("refs/crewdeck/kept/{task}"));
    assert_eq!(report.kept.head, head);
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        head
    );
    assert!(!fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn a_missing_or_changed_marker_is_not_accepted_as_crewdeck_owned() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(
        &fixture.repo,
        &argv!["symbolic-ref", "-d", format!("refs/crewdeck/tasks/{task}")],
    );

    let err = fixture.git.open_worktree(task).await.unwrap_err();

    assert!(
        matches!(err, Error::NotOwned { task_id, .. } if task_id == task),
        "{err}"
    );
    let err = fixture.git.inspect(&worktree).await.unwrap_err();
    assert!(
        matches!(err, Error::NotOwned { task_id, .. } if task_id == task),
        "{err}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_worktree_path_is_not_accepted_as_crewdeck_owned() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let relocated = fixture
        .worktrees
        .parent()
        .unwrap()
        .join("relocated worktree");
    fs::rename(&worktree.path, &relocated).unwrap();
    std::os::unix::fs::symlink(&relocated, &worktree.path).unwrap();

    let assert_not_owned = |error: Error| {
        assert!(
            matches!(
                error,
                Error::NotOwned { task_id, ref reason }
                    if task_id == task && reason.contains("symbolic link")
            ),
            "{error}"
        );
    };
    assert_not_owned(fixture.git.open_worktree(task).await.unwrap_err());
    assert_not_owned(fixture.git.inspect(&worktree).await.unwrap_err());
    assert_not_owned(fixture.git.land(&worktree).await.unwrap_err());
    assert_not_owned(fixture.git.validate_discard(task, &head).await.unwrap_err());
    assert_not_owned(
        fixture
            .git
            .discard(&worktree, DiscardUncommitted::Yes)
            .await
            .unwrap_err(),
    );
    assert_not_owned(
        fixture
            .git
            .discard_task(task, &head, DiscardUncommitted::Yes)
            .await
            .unwrap_err(),
    );

    assert!(
        fs::symlink_metadata(&worktree.path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(relocated.join("task.txt")).unwrap(),
        "task\n"
    );
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn invalid_or_missing_bases_are_refused_before_any_worktree_is_created() {
    let fixture = Fixture::new();
    let task = TaskId::new();

    let invalid = fixture
        .git
        .create_worktree(task, "refs/remotes/origin/main")
        .await
        .unwrap_err();
    assert!(matches!(invalid, Error::Invalid(_)), "{invalid}");
    let missing = fixture
        .git
        .create_worktree(task, "missing-base")
        .await
        .unwrap_err();
    assert!(
        matches!(missing, Error::BaseNotFound(ref base) if base == "missing-base"),
        "{missing}"
    );
    assert!(!fixture.worktrees.join(task.to_string()).exists());
}

#[tokio::test]
async fn git_failures_carry_the_real_stderr() {
    let temp = tempfile::tempdir().unwrap();
    let not_a_repo = temp.path().join("not-a-repo");
    fs::create_dir(&not_a_repo).unwrap();
    let git = Git::new(&not_a_repo, temp.path().join("worktrees"));

    let expected = git_command(&not_a_repo, &argv!["rev-parse", "--git-dir"])
        .output()
        .unwrap();
    assert!(!expected.status.success());
    let expected = String::from_utf8_lossy(&expected.stderr).trim().to_owned();
    assert!(!expected.is_empty());

    let err = git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap_err();

    assert!(
        matches!(err, Error::Git { ref stderr, .. } if stderr.trim() == expected),
        "{err}"
    );
}

#[tokio::test]
async fn opening_a_missing_worktree_is_a_typed_not_found() {
    let fixture = Fixture::new();
    let task = TaskId::new();

    let err = fixture.git.open_worktree(task).await.unwrap_err();

    assert!(matches!(err, Error::NotFound(id) if id == task), "{err}");
}

#[tokio::test]
async fn a_worktree_switched_to_another_branch_is_not_accepted_as_crewdeck_owned() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(
        &worktree.path,
        &argv!["checkout", "-q", "-b", "impersonator"],
    );

    let err = fixture.git.open_worktree(task).await.unwrap_err();

    assert!(
        matches!(err, Error::NotOwned { task_id, .. } if task_id == task),
        "{err}"
    );
}

#[tokio::test]
async fn a_full_ref_name_is_refused_as_a_base() {
    let fixture = Fixture::new();
    let task = TaskId::new();

    let err = fixture
        .git
        .create_worktree(task, "refs/heads/main")
        .await
        .unwrap_err();

    assert!(matches!(err, Error::Invalid(_)), "{err}");
    assert!(!fixture.worktrees.join(task.to_string()).exists());
    assert!(!fixture.git.task_branch_exists(task).await.unwrap());
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
}

#[tokio::test]
async fn a_failed_worktree_add_leaves_nothing_behind() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    fixture.install_hook("post-checkout", "exit 1\n");

    let err = fixture.git.create_worktree(task, "main").await.unwrap_err();

    assert!(matches!(err, Error::Git { .. }), "{err}");
    assert!(!fixture.worktrees.join(task.to_string()).exists());
    assert!(!fixture.git.task_branch_exists(task).await.unwrap());
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));

    fixture.install_hook("post-checkout", "exit 0\n");
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    assert_eq!(fixture.git.open_worktree(task).await.unwrap(), worktree);
}

#[tokio::test]
async fn a_task_whose_base_was_deleted_can_still_be_discarded_and_its_work_kept() {
    let fixture = Fixture::new();
    git(&fixture.repo, &argv!["branch", "feature-x"]);
    let task = TaskId::new();
    let worktree = fixture
        .git
        .create_worktree(task, "feature-x")
        .await
        .unwrap();
    let head = fixture.commit_file(&worktree.path, "feature.txt", "feature\n", "feature");
    git(&fixture.repo, &argv!["branch", "-D", "feature-x"]);

    let opened = fixture.git.open_worktree(task).await.unwrap();
    assert_eq!(opened, worktree);
    let err = fixture.git.inspect(&opened).await.unwrap_err();
    assert!(
        matches!(err, Error::BaseNotFound(ref base) if base == "feature-x"),
        "{err}"
    );
    let err = fixture.git.land(&opened).await.unwrap_err();
    assert!(
        matches!(err, Error::BaseNotFound(ref base) if base == "feature-x"),
        "{err}"
    );

    let report = fixture
        .git
        .discard(&opened, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(report.kept.head, head);
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        head
    );
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
}

#[tokio::test]
async fn discarding_a_landed_task_moves_its_earlier_kept_ref_to_the_landed_head() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let first = fixture.commit_file(&worktree.path, "first.txt", "first\n", "first");
    git(
        &fixture.repo,
        &argv!["worktree", "lock", worktree.path.clone()],
    );
    fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap_err();
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        first
    );
    git(
        &fixture.repo,
        &argv!["worktree", "unlock", worktree.path.clone()],
    );
    let second = fixture.commit_file(&worktree.path, "second.txt", "second\n", "second");
    fixture.git.land(&worktree).await.unwrap();

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(report.kept.head, second);
    assert_eq!(
        fixture.crewdeck_refs(),
        format!("{second} commit\trefs/crewdeck/kept/{task}")
    );
    let err = fixture.git.create_worktree(task, "main").await.unwrap_err();
    assert!(
        matches!(err, Error::KeptWorkExists { task_id, .. } if task_id == task),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_write_in_one_repo_does_not_block_another_repo() {
    let slow = Fixture::new();
    let other = Fixture::new();
    let release = slow._temp.path().join("release");
    let release_path = release.to_string_lossy().replace('\\', "/");
    slow.install_hook(
        "post-checkout",
        &format!("while [ ! -e '{release_path}' ]; do sleep 0.1; done\n"),
    );
    let slow_task = TaskId::new();
    let slow_git = slow.git.clone();
    let blocked = tokio::spawn(async move { slow_git.create_worktree(slow_task, "main").await });
    while !slow.worktrees.join(slow_task.to_string()).exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let created = tokio::time::timeout(
        Duration::from_secs(30),
        other.git.create_worktree(TaskId::new(), "main"),
    )
    .await;
    fs::write(&release, "").unwrap();

    created
        .expect("a write in another repo waited for the slow repo")
        .unwrap();
    blocked.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_unrelated_existing_kept_ref_is_joined_with_the_new_head_and_never_lost() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let unrelated = fixture.commit_file(&fixture.repo, "base.txt", "base\n", "unrelated");
    let kept = format!("refs/crewdeck/kept/{task}");
    git(
        &fixture.repo,
        &argv!["update-ref", kept.clone(), unrelated.clone()],
    );
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(report.kept.reference, kept);
    assert_eq!(fixture.ref_value(&kept), report.kept.head);
    assert_eq!(
        git(&fixture.repo, &argv!["rev-parse", format!("{kept}^1")]),
        unrelated
    );
    assert_eq!(
        git(&fixture.repo, &argv!["rev-parse", format!("{kept}^2")]),
        head
    );
    assert_eq!(
        git(&fixture.repo, &argv!["show", format!("{kept}:task.txt")]),
        "task"
    );
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
}

fn kept_contains(fixture: &Fixture, task: TaskId, commit: &str) -> bool {
    git_status(
        &fixture.repo,
        &argv![
            "merge-base",
            "--is-ancestor",
            commit.to_owned(),
            format!("refs/crewdeck/kept/{task}"),
        ],
    )
}

async fn fail_a_dirty_discard(fixture: &Fixture, worktree: &TaskWorktree) -> String {
    write_file(&worktree.path, "notes.txt", "uncommitted\n");
    let snapshot = fail_a_discard(fixture, worktree).await;
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["show", format!("{snapshot}:notes.txt")]
        ),
        "uncommitted"
    );
    snapshot
}

async fn fail_a_discard(fixture: &Fixture, worktree: &TaskWorktree) -> String {
    git(
        &fixture.repo,
        &argv!["worktree", "lock", worktree.path.clone()],
    );
    fixture
        .git
        .discard(worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();
    git(
        &fixture.repo,
        &argv!["worktree", "unlock", worktree.path.clone()],
    );
    let task = worktree.task_id;
    fixture.ref_value(&format!("refs/crewdeck/kept/{task}"))
}

#[tokio::test]
async fn a_discard_retried_after_a_partial_failure_keeps_the_first_snapshot() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let first_snapshot = fail_a_dirty_discard(&fixture, &worktree).await;
    assert!(worktree.path.is_dir());

    let report = fixture
        .git
        .discard_task(task, &head, DiscardUncommitted::Yes)
        .await
        .unwrap();

    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        report.kept.head
    );
    assert!(kept_contains(&fixture, task, &first_snapshot));
    assert!(kept_contains(&fixture, task, &head));
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn landing_after_a_partial_discard_still_cleans_up_and_keeps_both() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let first_snapshot = fail_a_dirty_discard(&fixture, &worktree).await;
    let landed = fixture.commit_all(&worktree.path, "commit the notes");
    fixture.git.land(&worktree).await.unwrap();

    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(fixture.ref_value("refs/heads/main"), landed);
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{task}")),
        report.kept.head
    );
    assert!(kept_contains(&fixture, task, &first_snapshot));
    assert!(kept_contains(&fixture, task, &landed));
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn inspect_reports_renames_with_their_original_path() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(
        &worktree.path,
        &argv!["mv", "initial.txt", "renamed file.txt"],
    );

    let inspection = fixture.git.inspect(&worktree).await.unwrap();

    assert_eq!(inspection.dirty_files.len(), 1, "{inspection:?}");
    let renamed = &inspection.dirty_files[0];
    assert_eq!(renamed.path, "renamed file.txt");
    assert_eq!(renamed.original_path.as_deref(), Some("initial.txt"));
    assert_eq!((renamed.index_status, renamed.worktree_status), ('R', ' '));
}

#[tokio::test]
async fn creation_uses_the_local_base_branch_even_when_a_tag_has_the_same_name() {
    let fixture = Fixture::new();
    let initial = fixture.head();
    let branch_head = fixture.commit_file(&fixture.repo, "base.txt", "base\n", "base moved");
    git(&fixture.repo, &argv!["tag", "main", initial]);
    assert_ne!(fixture.ref_value("refs/tags/main"), branch_head);
    let task = TaskId::new();

    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();

    assert_eq!(
        git(&worktree.path, &argv!["rev-parse", "HEAD"]),
        branch_head
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_task_operations_on_one_repo_all_succeed() {
    let fixture = Fixture::new();
    let tasks: Vec<TaskId> = (0..12).map(|_| TaskId::new()).collect();

    let creates = tasks.iter().map(|&task| {
        let git = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
        tokio::spawn(async move { git.create_worktree(task, "main").await })
    });
    let mut worktrees = Vec::new();
    for create in creates.collect::<Vec<_>>() {
        worktrees.push(create.await.unwrap().unwrap());
    }
    for &task in &tasks {
        assert!(fixture.base_recorded(task));
    }
    for worktree in &worktrees {
        fixture.commit_file(&worktree.path, "work.txt", &worktree.branch, "work");
    }

    let lands = worktrees.iter().cloned().map(|worktree| {
        let git = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
        tokio::spawn(async move { git.land(&worktree).await })
    });
    let mut landed = 0;
    for land in lands.collect::<Vec<_>>() {
        match land.await.unwrap() {
            Ok(_) => landed += 1,
            Err(Error::NotFastForward { .. }) => {}
            Err(err) => panic!("{err}"),
        }
    }
    assert_eq!(landed, 1);

    let discards = worktrees.into_iter().map(|worktree| {
        let git = Git::new(fixture.repo.clone(), fixture.worktrees.clone());
        tokio::spawn(async move { git.discard(&worktree, DiscardUncommitted::No).await })
    });
    for discard in discards.collect::<Vec<_>>() {
        discard.await.unwrap().unwrap();
    }
    for &task in &tasks {
        assert!(!fixture.base_recorded(task));
    }
    assert_eq!(
        git(
            &fixture.repo,
            &argv![
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/crewdeck/"
            ],
        ),
        ""
    );
    assert!(!fixture.worktrees.read_dir().unwrap().any(|_| true));
}

#[tokio::test]
async fn repo_root_returns_the_top_level_for_a_repository() {
    let fixture = Fixture::new();

    let root = crewdeck_git::repo_root(&fixture.repo).await.unwrap();

    assert_eq!(
        fs::canonicalize(root).unwrap(),
        fs::canonicalize(&fixture.repo).unwrap()
    );
}

#[tokio::test]
async fn repo_root_returns_the_top_level_for_a_subfolder() {
    let fixture = Fixture::new();
    let nested = fixture.repo.join("a/b");
    fs::create_dir_all(&nested).unwrap();

    let root = crewdeck_git::repo_root(&nested).await.unwrap();

    assert_eq!(
        fs::canonicalize(root).unwrap(),
        fs::canonicalize(&fixture.repo).unwrap()
    );
}

#[tokio::test]
async fn repo_root_refuses_a_plain_folder() {
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("plain");
    fs::create_dir(&plain).unwrap();

    let error = crewdeck_git::repo_root(&plain).await.unwrap_err();

    assert!(
        matches!(error, Error::NotARepository(ref path) if path == &plain),
        "{error}"
    );
}

#[tokio::test]
async fn repo_root_refuses_a_missing_folder() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing");

    let error = crewdeck_git::repo_root(&missing).await.unwrap_err();

    assert!(
        matches!(error, Error::ProjectFolderMissing(ref path) if path == &missing),
        "{error}"
    );
}

#[tokio::test]
async fn repo_root_refuses_a_bare_repository() {
    let temp = tempfile::tempdir().unwrap();
    let bare = temp.path().join("bare.git");
    git(temp.path(), &argv!["init", "--bare", "-q", bare.clone()]);

    let error = crewdeck_git::repo_root(&bare).await.unwrap_err();

    assert!(
        matches!(error, Error::BareRepository(ref path) if path == &bare),
        "{error}"
    );
}

#[tokio::test]
async fn current_branch_names_the_checked_out_branch_and_refuses_a_detached_head() {
    let fixture = Fixture::new();
    assert_eq!(fixture.git.current_branch().await.unwrap(), "main");

    git(
        &fixture.repo,
        &argv!["checkout", "--quiet", "--detach", "HEAD"],
    );
    let err = fixture.git.current_branch().await.unwrap_err();
    assert!(matches!(err, Error::DetachedHead), "{err}");
}

#[tokio::test]
async fn land_refuses_a_dirty_target_checkout_without_touching_it() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let base_before = fixture.head();
    fs::write(fixture.repo.join("initial.txt"), "do not touch\n").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::BaseCheckoutDirty { ref base, ref files, .. }
                if base == "main" && files.iter().map(|file| file.path.as_str()).eq(["initial.txt"])
        ),
        "{error}"
    );
    assert_eq!(fixture.head(), base_before);
    assert!(!fixture.repo.join("task.txt").exists());
    assert_eq!(
        fs::read_to_string(fixture.repo.join("initial.txt")).unwrap(),
        "do not touch\n"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn land_leaves_untracked_files_in_the_target_checkout_alone() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    fs::write(fixture.repo.join("scratch.txt"), "my notes\n").unwrap();

    let report = fixture.git.land(&worktree).await.unwrap();

    assert_eq!(report.base_after, head);
    assert_eq!(fixture.head(), head);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("task.txt")).unwrap(),
        "task\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.repo.join("scratch.txt")).unwrap(),
        "my notes\n"
    );
}

#[tokio::test]
async fn land_reports_git_refusing_to_overwrite_an_untracked_target_file() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let base_before = fixture.head();
    fs::write(fixture.repo.join("task.txt"), "mine\n").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::BaseCheckoutRefused { ref base, ref reason, .. }
                if base == "main" && reason.contains("untracked") && reason.contains("task.txt")
        ),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("git refused to update its checkout"),
        "{error}"
    );
    assert_eq!(fixture.head(), base_before);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("task.txt")).unwrap(),
        "mine\n"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn land_reports_a_locked_target_checkout_as_a_git_failure_and_can_retry() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let base_before = fixture.head();
    let lock = fixture.repo.join(".git").join("index.lock");
    fs::write(&lock, "").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Git { ref stderr, .. } if stderr.contains("index.lock")
        ),
        "{error}"
    );
    assert_eq!(fixture.head(), base_before);
    assert!(!fixture.repo.join("task.txt").exists());

    fs::remove_file(&lock).unwrap();
    let report = fixture.git.land(&worktree).await.unwrap();
    assert_eq!(report.base_after, head);
    assert_eq!(fixture.head(), head);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("task.txt")).unwrap(),
        "task\n"
    );
}

#[tokio::test]
async fn land_at_refuses_when_the_branch_head_moved() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let reviewed = fixture.commit_file(&worktree.path, "one.txt", "one\n", "one");
    fixture.commit_file(&worktree.path, "two.txt", "two\n", "two");
    let base_before = fixture.head();

    let error = fixture
        .git
        .land_at(&worktree, &reviewed, &base_before)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::HeadMoved { ref expected, .. } if expected == &reviewed
        ),
        "{error}"
    );
    assert_eq!(fixture.head(), base_before);
    assert!(!fixture.repo.join("one.txt").exists());
}

#[tokio::test]
async fn land_at_refuses_when_the_reviewed_base_head_moved() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let reviewed_base = fixture.head();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let moved_base = fixture.commit_file(&fixture.repo, "base.txt", "base\n", "move base");

    let error = fixture
        .git
        .land_at(&worktree, &head, &reviewed_base)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::BaseMoved {
                ref base,
                ref expected,
                ref actual,
            } if base == "main" && expected == &reviewed_base && actual == &moved_base
        ),
        "{error}"
    );
    assert_eq!(fixture.head(), moved_base);
    assert!(!fixture.repo.join("task.txt").exists());
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn change_summary_reports_subjects_files_and_line_counts() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fixture.commit_file(&worktree.path, "initial.txt", "changed\n", "change initial");
    fixture.commit_file(
        &worktree.path,
        "nested/new file.txt",
        "one\ntwo\n",
        "add nested file",
    );

    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    let summary = fixture
        .git
        .change_summary(&worktree, &inspection.base_head, &inspection.head)
        .await
        .unwrap();

    assert_eq!(summary.subjects, vec!["add nested file", "change initial"]);
    assert_eq!(
        summary.files,
        vec!["initial.txt".to_owned(), "nested/new file.txt".to_owned()]
    );
    assert_eq!(summary.insertions, 3);
    assert_eq!(summary.deletions, 1);

    fixture.commit_file(&worktree.path, "later.txt", "later\n", "later task work");
    fixture.commit_file(&fixture.repo, "base.txt", "base moved\n", "move base");
    let pinned = fixture
        .git
        .change_summary(&worktree, &inspection.base_head, &inspection.head)
        .await
        .unwrap();
    assert_eq!(pinned, summary);
}

#[tokio::test]
async fn change_summary_preserves_empty_commit_subjects() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    write_file(&worktree.path, "empty-message.txt", "change\n");
    git(&worktree.path, &argv!["add", "empty-message.txt"]);
    git(
        &worktree.path,
        &argv!["commit", "-q", "--allow-empty-message", "-m", ""],
    );

    let inspection = fixture.git.inspect(&worktree).await.unwrap();
    let summary = fixture
        .git
        .change_summary(&worktree, &inspection.base_head, &inspection.head)
        .await
        .unwrap();

    assert_eq!(inspection.ahead_of_base, 1);
    assert_eq!(summary.subjects, vec![String::new()]);
}

#[tokio::test]
async fn discard_task_refuses_when_the_branch_head_moved() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let reviewed = fixture.commit_file(&worktree.path, "one.txt", "one\n", "one");
    fixture.commit_file(&worktree.path, "two.txt", "two\n", "two");

    let error = fixture
        .git
        .discard_task(task, &reviewed, DiscardUncommitted::No)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::HeadMoved { ref expected, .. } if expected == &reviewed
        ),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .starts_with("task branch head moved after it was reviewed:"),
        "{error}"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn land_refuses_to_replace_an_ignored_target_file() {
    let fixture = Fixture::new();
    fixture.commit_file(
        &fixture.repo,
        ".gitignore",
        "generated.txt\n",
        "ignore generated",
    );
    let base_before = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    fs::remove_file(worktree.path.join(".gitignore")).unwrap();
    write_file(&worktree.path, "generated.txt", "from task\n");
    fixture.commit_all(&worktree.path, "track generated output");
    fs::write(fixture.repo.join("generated.txt"), "local ignored work\n").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    match error {
        Error::BaseCheckoutRefused { base, reason, .. } => {
            assert_eq!(base, "main");
            assert!(reason.contains("generated.txt"), "{reason}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fixture.head(), base_before);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("generated.txt")).unwrap(),
        "local ignored work\n"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn land_refuses_when_a_directory_typechange_would_remove_an_ignored_file() {
    let fixture = Fixture::new();
    fixture.commit_file(
        &fixture.repo,
        ".gitignore",
        "a/unrelated\n",
        "ignore generated files",
    );
    fixture.commit_file(&fixture.repo, "a/b", "base\n", "add nested base file");
    let base_before = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(&worktree.path, &argv!["rm", "-q", "a/b"]);
    let task_directory = worktree.path.join("a");
    if task_directory.exists() {
        fs::remove_dir(&task_directory).unwrap();
    }
    write_file(&worktree.path, "a", "from task\n");
    fixture.commit_all(&worktree.path, "replace the directory with a file");
    fs::write(fixture.repo.join("a/unrelated"), "local ignored work\n").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    match error {
        Error::BaseCheckoutRefused { base, reason, .. } => {
            assert_eq!(base, "main");
            assert!(reason.contains("would lose untracked files"), "{reason}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fixture.head(), base_before);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("a/unrelated")).unwrap(),
        "local ignored work\n"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn land_refuses_when_an_ignored_file_blocks_an_incoming_directory() {
    let fixture = Fixture::new();
    fixture.commit_file(&fixture.repo, ".gitignore", "a\n", "ignore generated file");
    let base_before = fixture.head();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    git(&worktree.path, &argv!["rm", "-q", ".gitignore"]);
    write_file(&worktree.path, "a/b", "from task\n");
    fixture.commit_all(&worktree.path, "add a nested generated file");
    fs::write(fixture.repo.join("a"), "local ignored work\n").unwrap();

    let error = fixture.git.land(&worktree).await.unwrap_err();

    match error {
        Error::BaseCheckoutRefused { base, reason, .. } => {
            assert_eq!(base, "main");
            assert!(reason.contains("would be overwritten by merge"), "{reason}");
            assert!(reason.contains("\ta\n"), "{reason}");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fixture.head(), base_before);
    assert_eq!(
        fs::read_to_string(fixture.repo.join("a")).unwrap(),
        "local ignored work\n"
    );
    assert!(worktree.path.is_dir());
    assert!(fixture.branch_exists(&worktree.local_branch()));
}

#[tokio::test]
async fn a_failed_discard_preserves_the_worktree_index() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    write_file(&worktree.path, "initial.txt", "staged change\n");
    git(&worktree.path, &argv!["add", "initial.txt"]);
    write_file(&worktree.path, "notes.txt", "untracked\n");
    git(
        &fixture.repo,
        &argv!["worktree", "lock", worktree.path.clone()],
    );

    fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap_err();

    git(
        &fixture.repo,
        &argv!["worktree", "unlock", worktree.path.clone()],
    );
    assert_eq!(
        git(&worktree.path, &argv!["diff", "--cached", "--name-only"]),
        "initial.txt"
    );
    assert_eq!(
        git(
            &worktree.path,
            &argv!["ls-files", "--others", "--exclude-standard"],
        ),
        "notes.txt"
    );
    let snapshot = fixture.ref_value(&format!("refs/crewdeck/kept/{task}"));
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["show", format!("{snapshot}:notes.txt")]
        ),
        "untracked"
    );
}

#[tokio::test]
async fn a_discard_interrupted_after_worktree_removal_can_be_retried() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    let lock = fixture
        .repo
        .join(".git")
        .join("refs")
        .join("heads")
        .join(format!("crewdeck/work/{task}/task.lock"));
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&lock, "").unwrap();

    let error = fixture
        .git
        .discard_task(task, &head, DiscardUncommitted::No)
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::CleanupIncomplete { task_id, .. } if task_id == task),
        "{error}"
    );
    assert!(!worktree.path.exists());
    assert!(fixture.branch_exists(&worktree.local_branch()));
    assert!(fixture.marker_exists(task));
    assert!(fixture.base_recorded(task));
    fs::remove_file(&lock).unwrap();

    let report = fixture
        .git
        .discard_task(task, &head, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(report.kept.head, head);
    assert!(!fixture.branch_exists(&worktree.local_branch()));
    assert!(!fixture.marker_exists(task));
    assert!(!fixture.base_recorded(task));
    fixture
        .git
        .discard_task(task, &head, DiscardUncommitted::No)
        .await
        .unwrap();
}

#[tokio::test]
async fn review_checkout_is_detached_at_the_requested_commit() {
    let fixture = Fixture::new();
    let first = fixture.head();
    fixture.commit_file(&fixture.repo, "second.txt", "second\n", "second");
    let head = fixture.head();
    assert_ne!(first, head);

    let checkout = fixture
        .git
        .create_review_checkout("review-one", &head)
        .await
        .unwrap();

    assert_eq!(checkout, fixture.worktrees.join("reviews/review-one"));
    assert_eq!(git(&checkout, &argv!["rev-parse", "HEAD"]), head);
    assert!(checkout.join("second.txt").is_file());
    assert!(!git_status(&checkout, &argv!["symbolic-ref", "-q", "HEAD"]));
    let duplicate = fixture
        .git
        .create_review_checkout("review-one", &head)
        .await
        .unwrap_err();
    assert!(
        matches!(duplicate, Error::ReviewCheckoutExists(_)),
        "{duplicate}"
    );
    let bogus = fixture
        .git
        .create_review_checkout("review-two", "not-a-commit")
        .await
        .unwrap_err();
    assert!(matches!(bogus, Error::Git { .. }), "{bogus}");
}

#[tokio::test]
async fn remove_review_checkout_only_removes_owned_review_checkouts() {
    let fixture = Fixture::new();
    let checkout = fixture
        .git
        .create_review_checkout("review-one", &fixture.head())
        .await
        .unwrap();

    fixture.git.remove_review_checkout(&checkout).await.unwrap();
    assert!(!checkout.exists());
    fixture.git.remove_review_checkout(&checkout).await.unwrap();

    let task = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let err = fixture
        .git
        .remove_review_checkout(&task.path)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::ReviewCheckoutNotOwned(_)), "{err}");
    assert!(task.path.exists());
}

#[tokio::test]
async fn a_review_checkout_whose_removal_was_cut_off_is_removed() {
    let fixture = Fixture::new();
    let checkout = fixture
        .git
        .create_review_checkout("review-one", &fixture.head())
        .await
        .unwrap();
    fs::remove_file(checkout.join(".git")).unwrap();

    fixture.git.remove_review_checkout(&checkout).await.unwrap();

    assert!(!checkout.exists());
    let listed = git_command(&fixture.repo, &argv!["worktree", "list", "--porcelain"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&listed.stdout).contains("review-one"));
}

fn drop_origin(repo: &Path) {
    let _ = git_command(repo, &argv!["remote", "remove", "origin"])
        .output()
        .unwrap();
}

#[tokio::test]
async fn remote_repo_id_parses_github_forms() {
    let fixture = Fixture::new();
    let cases = [
        ("git@github.com:owner/repo.git", "owner/repo"),
        ("git@github.com:owner/repo", "owner/repo"),
        ("https://github.com/owner/repo.git", "owner/repo"),
        ("https://github.com/owner/repo", "owner/repo"),
        ("https://user@github.com/owner/repo.git", "owner/repo"),
        ("http://github.com/owner/repo.git", "owner/repo"),
        ("ssh://git@github.com/owner/repo.git", "owner/repo"),
        ("ssh://git@github.com:22/owner/repo.git", "owner/repo"),
    ];
    for (url, expected) in cases {
        drop_origin(&fixture.repo);
        git(&fixture.repo, &argv!["remote", "add", "origin", url]);
        let id = fixture.git.remote_repo_id().await.unwrap();
        assert_eq!(id, expected, "url {url}");
    }
}

#[tokio::test]
async fn remote_repo_id_rejects_missing_or_unsupported_remotes() {
    let fixture = Fixture::new();
    let missing = fixture.git.remote_repo_id().await.unwrap_err();
    assert!(matches!(missing, Error::NoOriginRemote), "{missing}");

    for url in [
        "https://gitlab.com/owner/repo.git",
        "git@gitlab.com:owner/repo.git",
        "https://github.com/owner",
        "https://github.com/owner/repo/extra",
        "https://dev.azure.com/org/project/_git/repo",
        "git@ssh.dev.azure.com:v3/org/project/repo",
        "not a url",
    ] {
        drop_origin(&fixture.repo);
        git(&fixture.repo, &argv!["remote", "add", "origin", url]);
        let error = fixture.git.remote_repo_id().await.unwrap_err();
        assert!(
            matches!(error, Error::UnsupportedOrigin { .. }),
            "url {url}: {error}"
        );
    }
}

struct OriginFixture {
    fixture: Fixture,
    origin: PathBuf,
}

impl OriginFixture {
    fn new() -> Self {
        let fixture = Fixture::new();
        let origin = fixture.repo.parent().unwrap().join("origin.git");
        git(
            fixture.repo.parent().unwrap(),
            &argv!["init", "-q", "--bare", origin.clone()],
        );
        git(
            &fixture.repo,
            &argv!["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);
        Self { fixture, origin }
    }

    async fn sync(
        &self,
        worktree: &TaskWorktree,
        requested_bases: &[String],
    ) -> Option<SyncOutcome> {
        let fetched = self
            .fixture
            .git
            .fetch_task_branch(worktree)
            .await
            .unwrap()?;
        Some(
            self.fixture
                .git
                .apply_task_branch(worktree, &fetched, requested_bases)
                .await
                .unwrap(),
        )
    }

    fn cloud_rebase(&self, branch: &str, onto: &str) -> String {
        let clone = self.fixture.repo.parent().unwrap().join("cloud clone");
        git(&clone, &argv!["fetch", "-q", "origin"]);
        git(&clone, &argv!["checkout", "-q", branch]);
        git(&clone, &argv!["rebase", "-q", onto]);
        git(
            &clone,
            &argv!["push", "-q", "--force-with-lease", "origin", branch],
        );
        git(&clone, &argv!["rev-parse", "HEAD"])
    }

    fn cloud_push(&self, branch: &str, file: &str, content: &str) -> String {
        let clone = self.fixture.repo.parent().unwrap().join("cloud clone");
        let _ = fs::remove_dir_all(&clone);
        git(
            self.fixture.repo.parent().unwrap(),
            &argv![
                "clone",
                "-q",
                self.origin.to_str().unwrap(),
                clone.to_str().unwrap()
            ],
        );
        git(&clone, &argv!["config", "user.name", "cloud"]);
        git(&clone, &argv!["config", "user.email", "cloud@example.test"]);
        git(&clone, &argv!["config", "core.autocrlf", "false"]);
        git(
            &clone,
            &argv!["checkout", "-q", "-b", branch, "origin/main"],
        );
        write_file(&clone, file, content);
        git(&clone, &argv!["add", "--", file.to_owned()]);
        git(&clone, &argv!["commit", "-q", "-m", "cloud work"]);
        let sha = git(&clone, &argv!["rev-parse", "HEAD"]);
        git(&clone, &argv!["push", "-q", "origin", branch]);
        sha
    }
}

#[tokio::test]
async fn commit_on_remote_is_true_when_origin_contains_the_commit() {
    let origin = OriginFixture::new();
    let head = origin.fixture.head();
    assert!(
        origin.fixture.git.commit_on_remote(&head).await.unwrap(),
        "pushed base should be on the remote"
    );
}

#[tokio::test]
async fn commit_on_remote_is_false_for_an_unpushed_commit() {
    let origin = OriginFixture::new();
    let unpushed =
        origin
            .fixture
            .commit_file(&origin.fixture.repo, "local.txt", "local\n", "local only");
    assert!(
        !origin
            .fixture
            .git
            .commit_on_remote(&unpushed)
            .await
            .unwrap(),
        "unpushed commit should not be on the remote"
    );
}

#[tokio::test]
async fn cloud_sync_reports_not_pushed() {
    let origin = OriginFixture::new();
    let task = TaskId::new();
    let worktree = origin
        .fixture
        .git
        .create_worktree(task, "main")
        .await
        .unwrap();
    let outcome = origin.sync(&worktree, &[]).await;
    assert_eq!(outcome, None);
}

#[tokio::test]
async fn cloud_sync_reports_unchanged_when_head_matches() {
    let origin = OriginFixture::new();
    let task = TaskId::new();
    let worktree = origin
        .fixture
        .git
        .create_worktree(task, "main")
        .await
        .unwrap();
    let base = origin.fixture.head();
    git(
        &origin.fixture.repo,
        &argv![
            "push",
            "-q",
            "origin",
            format!("{base}:refs/heads/{}", worktree.branch)
        ],
    );
    let outcome = origin.sync(&worktree, &[]).await;
    assert_eq!(outcome, Some(SyncOutcome::Unchanged));
}

#[tokio::test]
async fn cloud_sync_fast_forwards_updated_work() {
    let origin = OriginFixture::new();
    let task = TaskId::new();
    let worktree = origin
        .fixture
        .git
        .create_worktree(task, "main")
        .await
        .unwrap();
    let pushed = origin.cloud_push(&worktree.branch, "cloud.txt", "cloud\n");
    let outcome = origin.sync(&worktree, &[]).await;
    assert_eq!(
        outcome,
        Some(SyncOutcome::Updated {
            head: pushed.clone()
        })
    );
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    assert_eq!(head, pushed);
    assert_eq!(
        fs::read_to_string(worktree.path.join("cloud.txt")).unwrap(),
        "cloud\n"
    );
    let repeat = origin.sync(&worktree, &[]).await;
    assert_eq!(repeat, Some(SyncOutcome::Unchanged));
}

#[tokio::test]
async fn cloud_sync_reports_diverged_and_leaves_the_worktree() {
    let origin = OriginFixture::new();
    let task = TaskId::new();
    let worktree = origin
        .fixture
        .git
        .create_worktree(task, "main")
        .await
        .unwrap();
    origin.cloud_push(&worktree.branch, "cloud.txt", "cloud\n");
    let local =
        origin
            .fixture
            .commit_file(&worktree.path, "local.txt", "local\n", "local divergence");
    let outcome = origin.sync(&worktree, &[]).await;
    assert_eq!(
        outcome,
        Some(SyncOutcome::Diverged {
            local: local.clone()
        })
    );
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    assert_eq!(head, local, "diverged sync must not move the worktree");
}

#[tokio::test]
async fn cloud_sync_has_nothing_to_take_when_the_worktree_is_ahead() {
    let origin = OriginFixture::new();
    let worktree = origin
        .fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    origin.cloud_push(&worktree.branch, "cloud.txt", "cloud\n");
    origin.sync(&worktree, &[]).await;
    let local = origin
        .fixture
        .commit_file(&worktree.path, "local.txt", "local\n", "local work");
    assert_eq!(
        origin.sync(&worktree, &[]).await,
        Some(SyncOutcome::Unchanged)
    );
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), local);
}

#[tokio::test]
async fn the_second_of_two_cloud_tasks_lands_after_the_requested_rebase() {
    let origin = OriginFixture::new();
    let crewdeck = &origin.fixture.git;
    let a = crewdeck
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let b = crewdeck
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    origin.cloud_push(&a.branch, "a.txt", "a\n");
    origin.sync(&a, &[]).await;
    let before = origin.cloud_push(&b.branch, "b.txt", "b\n");
    origin.sync(&b, &[]).await;
    crewdeck.land(&a).await.unwrap();
    assert!(matches!(
        crewdeck.land(&b).await,
        Err(Error::NotFastForward { .. })
    ));

    let moved_base = origin.fixture.head();
    let rebased = origin.cloud_rebase(&b.branch, &moved_base);
    let unasked = origin.sync(&b, &[]).await;
    assert_eq!(
        unasked,
        Some(SyncOutcome::Diverged {
            local: before.clone()
        })
    );
    assert_eq!(git(&b.path, &argv!["rev-parse", "HEAD"]), before);

    write_file(&b.path, "notes.txt", "local edit\n");
    let blocked = crewdeck
        .apply_task_branch(&b, &rebased, std::slice::from_ref(&moved_base))
        .await;
    assert!(
        matches!(blocked, Err(Error::WorktreeDirty { .. })),
        "{blocked:?}"
    );
    assert_eq!(git(&b.path, &argv!["rev-parse", "HEAD"]), before);
    fs::remove_file(b.path.join("notes.txt")).unwrap();

    let kept_ref = Git::kept_ref(b.task_id);
    let accepted = origin.sync(&b, &[moved_base]).await;
    assert_eq!(
        accepted,
        Some(SyncOutcome::Rebased {
            head: rebased.clone(),
            kept_ref: kept_ref.clone(),
        })
    );
    assert_eq!(
        git(&origin.fixture.repo, &argv!["rev-parse", kept_ref]),
        before
    );
    crewdeck.land(&b).await.unwrap();
    assert_eq!(origin.fixture.head(), rebased);
    assert!(origin.fixture.repo.join("a.txt").exists());
    assert!(origin.fixture.repo.join("b.txt").exists());
}

#[tokio::test]
async fn unsupported_origins_are_reported_without_credentials() {
    let fixture = Fixture::new();
    for url in [
        "https://oauth2:s3cret@gitlab.com/owner/repo.git",
        "https://user:s3cret/x@gitlab.com/owner/repo.git",
        "https://gitlab.com/owner/repo.git?private_token=s3cret",
        "s3cret@gitlab.com:owner/repo.git",
    ] {
        drop_origin(&fixture.repo);
        git(&fixture.repo, &argv!["remote", "add", "origin", url]);
        let message = fixture.git.remote_repo_id().await.unwrap_err().to_string();
        assert!(!message.contains("s3cret"), "{message}");
        assert!(message.contains("gitlab.com"), "{message}");
    }
}

fn serve_unauthorized() -> std::net::SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let request = BufReader::new(stream.try_clone().unwrap());
            for line in request.lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            stream
                .write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"git\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        }
    });
    address
}

#[tokio::test]
async fn a_refused_origin_is_reported_without_its_token() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let address = serve_unauthorized();
    let url = format!("http://ghp_s3cret@{address}/owner/repo.git");
    git(&fixture.repo, &argv!["remote", "add", "origin", url]);
    git(&fixture.repo, &argv!["config", "credential.helper", ""]);
    git(&fixture.repo, &argv!["config", "http.proxy", ""]);
    for error in [
        fixture.git.fetch_task_branch(&worktree).await.unwrap_err(),
        fixture.git.remote_start(&worktree).await.unwrap_err(),
        fixture
            .git
            .commit_on_remote(&fixture.head())
            .await
            .unwrap_err(),
    ] {
        assert!(matches!(error, Error::Git { .. }), "{error}");
        let message = error.to_string();
        assert!(!message.contains("s3cret"), "{message}");
        assert!(message.contains(&format!("http://{address}")), "{message}");
    }
}

fn hang_origin(repo: &Path) {
    git(
        repo,
        &argv![
            "remote",
            "add",
            "origin",
            "ssh://git@example.invalid/owner/repo.git"
        ],
    );
    git(repo, &argv!["config", "core.sshCommand", "sleep 20; :"]);
}

async fn error_after_origin_stays_silent<T: std::fmt::Debug>(
    origin: &std::net::TcpListener,
    call: impl Future<Output = crewdeck_git::Result<T>>,
) -> Error {
    let mut call = std::pin::pin!(call);
    let connected = async {
        loop {
            let accepted = origin.accept();
            if accepted
                .as_ref()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::WouldBlock)
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            } else {
                return accepted.unwrap().0;
            }
        }
    };
    let reached = tokio::select! {
        biased;
        ended_early = &mut call => Err(ended_early),
        connection = connected => Ok(connection),
    };
    let _connection = reached.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(10), call)
        .await
        .unwrap()
        .unwrap_err()
}

#[tokio::test]
async fn a_hung_origin_times_out() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    origin.set_nonblocking(true).unwrap();
    let url = format!("git://{}/owner/repo.git", origin.local_addr().unwrap());
    git(&fixture.repo, &argv!["remote", "add", "origin", url]);
    let head = fixture.head();
    for error in [
        error_after_origin_stays_silent(&origin, fixture.git.fetch_task_branch(&worktree)).await,
        error_after_origin_stays_silent(&origin, fixture.git.remote_start(&worktree)).await,
        error_after_origin_stays_silent(&origin, fixture.git.commit_on_remote(&head)).await,
    ] {
        assert!(matches!(error, Error::NetworkTimeout { .. }), "{error}");
    }
}

#[tokio::test]
async fn local_writes_go_on_while_origin_hangs() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    fixture.commit_file(&worktree.path, "done.txt", "done\n", "done");
    hang_origin(&fixture.repo);
    let network = async {
        tokio::join!(
            fixture.git.fetch_task_branch(&worktree),
            fixture.git.remote_start(&worktree),
        )
    };
    tokio::select! {
        biased;
        outcome = network => panic!("origin answered: {outcome:?}"),
        landed = async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            fixture.git.land(&worktree).await
        } => {
            landed.unwrap();
        }
    }
}

#[tokio::test]
async fn remote_start_describes_the_task_branch_on_origin() {
    let origin = OriginFixture::new();
    let crewdeck = &origin.fixture.git;
    let worktree = crewdeck
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let base = origin.fixture.head();
    assert_eq!(
        crewdeck.remote_start(&worktree).await.unwrap(),
        RemoteStart {
            commit: base.clone(),
            commit_on_remote: true,
            branch: RemoteBranch::Missing,
        }
    );

    origin.cloud_push(&worktree.branch, "cloud.txt", "cloud\n");
    assert_eq!(
        crewdeck.remote_start(&worktree).await.unwrap(),
        RemoteStart {
            commit: base,
            commit_on_remote: true,
            branch: RemoteBranch::Continues,
        }
    );

    let local = origin
        .fixture
        .commit_file(&worktree.path, "local.txt", "local\n", "local work");
    assert_eq!(
        crewdeck.remote_start(&worktree).await.unwrap(),
        RemoteStart {
            commit: local,
            commit_on_remote: false,
            branch: RemoteBranch::Diverged,
        }
    );
}

#[tokio::test]
async fn a_commit_only_on_a_deleted_remote_branch_is_not_on_origin() {
    let origin = OriginFixture::new();
    let crewdeck = &origin.fixture.git;
    let pushed = origin.cloud_push("side", "side.txt", "side\n");
    git(&origin.fixture.repo, &argv!["fetch", "-q", "origin"]);
    assert!(crewdeck.commit_on_remote(&pushed).await.unwrap());
    git(
        &origin.origin,
        &argv!["update-ref", "-d", "refs/heads/side"],
    );
    assert!(!crewdeck.commit_on_remote(&pushed).await.unwrap());
}

#[tokio::test]
async fn an_unstarted_worktree_moves_to_a_rewritten_base() {
    let fixture = Fixture::new();
    let first = fixture.head();
    let old = fixture.commit_file(&fixture.repo, "old.txt", "old\n", "old base");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    git(&fixture.repo, &argv!["reset", "-q", "--hard", first]);
    let new = fixture.commit_file(&fixture.repo, "new.txt", "new\n", "new base");

    fixture
        .git
        .move_unstarted_worktree(&worktree, "main")
        .await
        .unwrap();

    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), new);
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["rev-parse", Git::kept_ref(worktree.task_id)]
        ),
        old
    );
}

fn without_optional_locks(test: &str) -> bool {
    const INSIDE: &str = "CREWDECK_GIT_TEST_WITHOUT_OPTIONAL_LOCKS";
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=1"])
        .env(INSIDE, "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}{errors}");
    assert!(text.contains("1 passed"), "{text}{errors}");
    false
}

fn give_new_time(path: &Path) {
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_hours(1))
        .unwrap();
}

#[tokio::test]
async fn an_unstarted_worktree_moves_when_a_file_only_has_a_new_time() {
    if !without_optional_locks("an_unstarted_worktree_moves_when_a_file_only_has_a_new_time") {
        return;
    }
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let new = fixture.commit_file(&fixture.repo, "initial.txt", "changed\n", "new base");
    give_new_time(&worktree.path.join("initial.txt"));

    fixture
        .git
        .move_unstarted_worktree(&worktree, "main")
        .await
        .unwrap();

    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), new);
}

#[tokio::test]
async fn rebased_cloud_work_is_taken_when_a_file_only_has_a_new_time() {
    if !without_optional_locks("rebased_cloud_work_is_taken_when_a_file_only_has_a_new_time") {
        return;
    }
    let origin = OriginFixture::new();
    let repo = &origin.fixture.repo;
    let worktree = origin
        .fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    origin.cloud_push(&worktree.branch, "work.txt", "work\n");
    origin.sync(&worktree, &[]).await;
    let moved_base = origin
        .fixture
        .commit_file(repo, "initial.txt", "changed\n", "new base");
    git(repo, &argv!["push", "-q", "origin", "main"]);
    let rebased = origin.cloud_rebase(&worktree.branch, &moved_base);
    give_new_time(&worktree.path.join("initial.txt"));

    let taken = origin.sync(&worktree, &[moved_base]).await;

    assert_eq!(
        taken,
        Some(SyncOutcome::Rebased {
            head: rebased,
            kept_ref: Git::kept_ref(worktree.task_id),
        })
    );
}

#[tokio::test]
async fn an_unstarted_worktree_with_changes_is_not_moved_to_another_base() {
    let fixture = Fixture::new();
    let main = fixture.head();
    git(&fixture.repo, &argv!["checkout", "-q", "-b", "feature-x"]);
    let feature = fixture.commit_file(&fixture.repo, "feature.txt", "feature\n", "feature");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "feature-x")
        .await
        .unwrap();
    let notes = worktree.path.join("notes.txt");
    fs::write(&notes, "notes\n").unwrap();

    let error = fixture
        .git
        .move_unstarted_worktree(&worktree, "main")
        .await
        .unwrap_err();

    assert!(matches!(error, Error::WorktreeDirty { .. }), "{error}");
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), feature);
    let reopened = fixture.git.open_worktree(worktree.task_id).await.unwrap();
    assert_eq!(reopened.base, "feature-x");

    fs::remove_file(notes).unwrap();
    fixture
        .git
        .move_unstarted_worktree(&worktree, "main")
        .await
        .unwrap();
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), main);
    let reopened = fixture.git.open_worktree(worktree.task_id).await.unwrap();
    assert_eq!(reopened.base, "main");
}

async fn committed_task(origin: &OriginFixture) -> (TaskWorktree, String) {
    let worktree = origin
        .fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let head = origin
        .fixture
        .commit_file(&worktree.path, "work.txt", "work\n", "work");
    (worktree, head)
}

fn origin_refs(origin: &OriginFixture) -> String {
    git(
        &origin.origin,
        &argv!["for-each-ref", "--format=%(refname) %(objectname)"],
    )
}

#[tokio::test]
async fn a_push_hook_written_in_the_task_worktree_never_runs() {
    let origin = OriginFixture::new();
    let fixture = &origin.fixture;
    git(&fixture.repo, &argv!["config", "core.hooksPath", ".hooks"]);
    let (worktree, head) = committed_task(&origin).await;
    let ran = fixture.repo.parent().unwrap().join("hook-ran");
    let hooks = worktree.path.join(".hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("pre-push");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\necho ran > '{}'\n",
            ran.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fixture
        .git
        .push_task_branch(&worktree, &head)
        .await
        .unwrap();

    assert!(origin_refs(&origin).contains(&head));
    assert!(!ran.exists());
}

#[tokio::test]
async fn the_start_of_a_change_is_where_it_left_the_branch_on_origin() {
    let origin = OriginFixture::new();
    let fixture = &origin.fixture;
    let start = fixture.head();
    let (_, head) = committed_task(&origin).await;
    let newer = fixture.commit_file(&fixture.repo, "newer.txt", "newer\n", "newer");
    git(&fixture.repo, &argv!["push", "-q", "origin", "main"]);

    let git_repo = &fixture.git;
    assert_eq!(
        git_repo
            .change_start_on_origin("main", &head, false)
            .await
            .unwrap(),
        None,
        "origin was not read yet"
    );
    for refresh in [true, false] {
        assert_eq!(
            git_repo
                .change_start_on_origin("main", &head, refresh)
                .await
                .unwrap()
                .as_deref(),
            Some(start.as_str())
        );
    }
    assert_ne!(start, newer);
    for (base, head) in [("main", "e".repeat(40)), ("missing", head)] {
        assert_eq!(
            git_repo
                .change_start_on_origin(base, &head, true)
                .await
                .unwrap(),
            None
        );
    }
}

#[tokio::test]
async fn the_target_on_origin_is_read_from_origin_itself() {
    let origin = OriginFixture::new();
    let fixture = &origin.fixture;
    let on_origin = fixture.head();
    git(
        &fixture.repo,
        &argv!["push", "-q", "origin", "main:refs/heads/refs/heads/release"],
    );
    let ahead = fixture.commit_file(&fixture.repo, "ahead.txt", "ahead\n", "ahead");
    assert_eq!(
        fixture.git.target_on_origin("main").await.unwrap(),
        on_origin
    );
    git(
        &origin.origin,
        &argv!["fetch", "-q", fixture.repo.clone(), "+main:main"],
    );
    assert_eq!(fixture.git.target_on_origin("main").await.unwrap(), ahead);
    assert!(matches!(
        fixture.git.target_on_origin("release").await,
        Err(Error::BaseNotOnOrigin { base }) if base == "release"
    ));
}

#[tokio::test]
async fn a_target_that_moved_on_origin_is_fetched_before_it_is_used() {
    let origin = OriginFixture::new();
    let fixture = &origin.fixture;
    let foreign = git(
        &origin.origin,
        &argv![
            "-c",
            "user.name=Other",
            "-c",
            "user.email=other@example.test",
            "commit-tree",
            "-p",
            "main",
            "-m",
            "foreign",
            "main^{tree}"
        ],
    );
    git(
        &origin.origin,
        &argv!["update-ref", "refs/heads/main", foreign.clone()],
    );
    let here = argv!["cat-file", "-e", foreign.clone()];
    assert!(!git_status(&fixture.repo, &here));

    let target = fixture.git.target_from_origin("main").await.unwrap();

    assert_eq!(target, foreign);
    assert!(git_status(&fixture.repo, &here));
}

#[tokio::test]
async fn push_task_branch_sends_only_that_branch_and_repeats_safely() {
    let origin = OriginFixture::new();
    let (worktree, head) = committed_task(&origin).await;
    git(
        &origin.fixture.repo,
        &argv!["tag", "-a", "-m", "t", "tagged"],
    );
    git(
        &origin.fixture.repo,
        &argv!["config", "push.followTags", "true"],
    );
    let main = origin.fixture.head();

    for _ in 0..2 {
        origin
            .fixture
            .git
            .push_task_branch(&worktree, &head)
            .await
            .unwrap();
    }

    assert_eq!(
        origin_refs(&origin),
        format!(
            "refs/heads/{} {head}\nrefs/heads/main {main}",
            worktree.branch
        )
    );
}

#[tokio::test]
async fn push_task_branch_refuses_another_head_and_never_overwrites_the_remote() {
    let origin = OriginFixture::new();
    let (worktree, head) = committed_task(&origin).await;
    let git_repo = &origin.fixture.git;

    let error = git_repo
        .push_task_branch(&worktree, &origin.fixture.head())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::HeadMoved { .. }), "{error}");

    origin.cloud_push(&worktree.branch, "foreign.txt", "foreign\n");
    let before = origin_refs(&origin);
    let error = git_repo
        .push_task_branch(&worktree, &head)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::TaskBranchDiverged { .. }), "{error}");
    assert_eq!(origin_refs(&origin), before);
}

#[tokio::test]
async fn push_task_branch_needs_the_target_and_its_commits_on_origin() {
    let origin = OriginFixture::new();
    origin.fixture.commit_file(
        &origin.fixture.repo,
        "private.txt",
        "private\n",
        "not pushed",
    );
    let (worktree, head) = committed_task(&origin).await;
    let before = origin_refs(&origin);

    let error = origin
        .fixture
        .git
        .push_task_branch(&worktree, &head)
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::BaseAheadOfOrigin { base } if base == "main"),
        "{error}"
    );
    assert_eq!(origin_refs(&origin), before);

    git(
        &origin.fixture.repo,
        &argv!["push", "-q", "origin", "main:other"],
    );
    git(
        &origin.origin,
        &argv!["update-ref", "-d", "refs/heads/main"],
    );
    let error = origin
        .fixture
        .git
        .push_task_branch(&worktree, &head)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::BaseNotOnOrigin { .. }), "{error}");
}

fn saved_start(from: TaskId, head: &str, start: &str) -> SavedStart {
    SavedStart {
        from_task_id: from,
        base: "main".to_owned(),
        head: head.to_owned(),
        start: start.to_owned(),
    }
}

async fn discarded_with_unfinished_edits(fixture: &Fixture) -> (TaskId, String, String) {
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    write_file(&worktree.path, "notes.txt", "unfinished\n");
    let report = fixture
        .git
        .discard(&worktree, DiscardUncommitted::Yes)
        .await
        .unwrap();
    assert_eq!(report.saved_head, report.kept.head);
    assert_ne!(report.saved_head, head);
    assert_eq!(report.base.as_deref(), Some("main"));
    (task, head, report.saved_head)
}

#[tokio::test]
async fn a_worktree_from_saved_work_holds_the_unfinished_edits_and_lands_on_the_target() {
    let fixture = Fixture::new();
    let main = fixture.head();
    let (old, head, saved) = discarded_with_unfinished_edits(&fixture).await;
    let task = TaskId::new();

    let worktree = fixture
        .git
        .create_worktree_from_saved(task, &saved_start(old, &head, &saved))
        .await
        .unwrap();

    assert_eq!(worktree.base, "main");
    assert_eq!(git(&worktree.path, &argv!["rev-parse", "HEAD"]), saved);
    assert_eq!(
        fs::read_to_string(worktree.path.join("notes.txt")).unwrap(),
        "unfinished\n"
    );
    assert_eq!(fixture.ref_value("refs/heads/main"), main);

    let landed = fixture.commit_file(&worktree.path, "more.txt", "more\n", "more");
    fixture.git.land(&worktree).await.unwrap();
    assert_eq!(fixture.ref_value("refs/heads/main"), landed);
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{old}")),
        saved,
        "the old kept ref does not move"
    );
}

#[tokio::test]
async fn saved_work_does_not_land_after_the_target_moved() {
    let fixture = Fixture::new();
    let (old, head, saved) = discarded_with_unfinished_edits(&fixture).await;
    let moved = fixture.commit_file(&fixture.repo, "other.txt", "other\n", "other");
    let worktree = fixture
        .git
        .create_worktree_from_saved(TaskId::new(), &saved_start(old, &head, &saved))
        .await
        .unwrap();

    let err = fixture.git.land(&worktree).await.unwrap_err();

    assert!(matches!(err, Error::NotFastForward { .. }), "{err}");
    assert_eq!(fixture.ref_value("refs/heads/main"), moved);
}

#[tokio::test]
async fn missing_or_changed_saved_work_and_a_deleted_target_create_nothing() {
    let fixture = Fixture::new();
    let (old, head, saved) = discarded_with_unfinished_edits(&fixture).await;
    let reference = format!("refs/crewdeck/kept/{old}");
    let task = TaskId::new();

    let mut gone = saved_start(old, &head, &saved);
    gone.base = "release".to_owned();
    fixture
        .git
        .create_worktree_from_saved(task, &gone)
        .await
        .unwrap_err();

    git(
        &fixture.repo,
        &argv!["update-ref", reference.clone(), fixture.head()],
    );
    let err = fixture
        .git
        .create_worktree_from_saved(task, &saved_start(old, &head, &saved))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SavedWorkChanged { .. }), "{err}");
    let absent = "1".repeat(40);
    let err = fixture
        .git
        .saved_work(old, &head, Some(&absent))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SavedWorkChanged { .. }), "{err}");

    git(&fixture.repo, &argv!["update-ref", "-d", reference]);
    let err = fixture
        .git
        .create_worktree_from_saved(task, &saved_start(old, &head, &saved))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SavedWorkMissing { .. }), "{err}");
    assert!(!fixture.git.task_branch_exists(task).await.unwrap());
    assert!(!fixture.worktrees.join(task.to_string()).exists());
}

#[tokio::test]
async fn work_saved_before_the_saved_head_was_recorded_is_still_found() {
    let fixture = Fixture::new();
    let (old, head, saved) = discarded_with_unfinished_edits(&fixture).await;
    assert_eq!(
        fixture.git.saved_work(old, &head, None).await.unwrap(),
        saved
    );

    let clean = TaskId::new();
    let worktree = fixture.git.create_worktree(clean, "main").await.unwrap();
    let clean_head = fixture.commit_file(&worktree.path, "clean.txt", "clean\n", "clean");
    fixture
        .git
        .discard(&worktree, DiscardUncommitted::No)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .git
            .saved_work(clean, &clean_head, None)
            .await
            .unwrap(),
        clean_head
    );
    let err = fixture
        .git
        .saved_work(clean, &fixture.head(), None)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::SavedWorkChanged { .. }), "{err}");
}

#[tokio::test]
async fn a_repeated_discard_reports_the_unfinished_edits_saved_the_first_time() {
    let fixture = Fixture::new();
    let (old, head, saved) = discarded_with_unfinished_edits(&fixture).await;

    let report = fixture
        .git
        .discard_task(old, &head, DiscardUncommitted::Yes)
        .await
        .unwrap();

    assert_eq!(report.saved_head, saved);
}

#[tokio::test]
async fn work_saved_after_a_partial_discard_is_the_second_snapshot() {
    let fixture = Fixture::new();
    let task = TaskId::new();
    let worktree = fixture.git.create_worktree(task, "main").await.unwrap();
    let head = fixture.commit_file(&worktree.path, "task.txt", "task\n", "task");
    fail_a_dirty_discard(&fixture, &worktree).await;
    write_file(&worktree.path, "second.txt", "second\n");

    let report = fixture
        .git
        .discard_task(task, &head, DiscardUncommitted::Yes)
        .await
        .unwrap();

    assert_ne!(report.saved_head, report.kept.head);
    assert_eq!(
        git(
            &fixture.repo,
            &argv!["show", format!("{}:second.txt", report.saved_head)]
        ),
        "second"
    );
    assert_eq!(
        fixture.git.saved_work(task, &head, None).await.unwrap(),
        report.saved_head
    );
}

async fn worktree_with_ignored_output(fixture: &Fixture) -> (TaskWorktree, String) {
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    write_file(&worktree.path, ".gitignore", "target/\n");
    write_file(&worktree.path, "task.txt", "task\n");
    let head = fixture.commit_all(&worktree.path, "task");
    write_file(&worktree.path, "target/output.txt", "output\n");
    (worktree, head)
}

async fn discard_at(fixture: &Fixture, worktree: &TaskWorktree, head: &str) -> String {
    let report = fixture
        .git
        .discard_task(worktree.task_id, head, DiscardUncommitted::Yes)
        .await
        .unwrap();
    assert!(!worktree.path.exists());
    assert!(!fixture.branch_exists(&worktree.local_branch()));
    assert!(!removal_marked(fixture, worktree.task_id));
    report.saved_head
}

fn saved_files(fixture: &Fixture, saved: &str) -> Vec<String> {
    git(
        &fixture.repo,
        &argv!["ls-tree", "-r", "--name-only", saved.to_owned()],
    )
    .lines()
    .map(str::to_owned)
    .collect()
}

async fn interrupt_a_discard(fixture: &Fixture, worktree: &TaskWorktree) -> String {
    let task = worktree.task_id;
    fixture.install_hook(
        "reference-transaction",
        &format!(
            "[ \"$1\" = committed ] || exit 0\n\
             grep -q ' refs/crewdeck/removing/{task}$' || exit 0\n\
             dir=$(git rev-parse --git-common-dir)\n\
             touch \"$dir/reached\"\n\
             tries=0\n\
             while [ ! -e \"$dir/released\" ] && [ $tries -lt 60 ]; do\n\
             sleep 1\n\
             tries=$((tries + 1))\n\
             done\n"
        ),
    );
    let git_dir = fixture.repo.join(".git");
    let running = tokio::spawn({
        let git = fixture.git.clone();
        let worktree = worktree.clone();
        async move { git.discard(&worktree, DiscardUncommitted::Yes).await }
    });
    tokio::time::timeout(Duration::from_secs(30), async {
        while !git_dir.join("reached").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    fs::write(git_dir.join("released"), "").unwrap();
    fs::remove_file(git_dir.join("hooks").join("reference-transaction")).unwrap();
    assert!(worktree.path.is_dir());
    fixture.ref_value(&format!("refs/crewdeck/kept/{task}"))
}

fn removal_marked(fixture: &Fixture, task: TaskId) -> bool {
    git_status(
        &fixture.repo,
        &argv![
            "show-ref",
            "--verify",
            "--quiet",
            format!("refs/crewdeck/removing/{task}")
        ],
    )
}

#[tokio::test]
async fn a_clean_discard_interrupted_while_removing_files_saves_the_whole_head() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    assert_eq!(interrupt_a_discard(&fixture, &worktree).await, head);
    fs::remove_file(worktree.path.join(".gitignore")).unwrap();
    fs::remove_file(worktree.path.join("task.txt")).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_eq!(saved, head);
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{}", worktree.task_id)),
        head
    );
}

#[tokio::test]
async fn a_dirty_discard_interrupted_while_removing_files_saves_every_edit() {
    for removed in [
        &["notes.txt"][..],
        &["task.txt", "notes.txt"],
        &[".gitignore", "initial.txt"],
    ] {
        let fixture = Fixture::new();
        let (worktree, head) = worktree_with_ignored_output(&fixture).await;
        write_file(&worktree.path, "notes.txt", "uncommitted\n");
        let first = interrupt_a_discard(&fixture, &worktree).await;
        for name in removed {
            fs::remove_file(worktree.path.join(name)).unwrap();
        }

        let saved = discard_at(&fixture, &worktree, &head).await;

        assert_eq!(saved, first, "{removed:?}");
        let again = fixture
            .git
            .create_worktree_from_saved(
                TaskId::new(),
                &saved_start(worktree.task_id, &head, &saved),
            )
            .await
            .unwrap();
        for (name, content) in [
            ("initial.txt", "initial\n"),
            ("task.txt", "task\n"),
            ("notes.txt", "uncommitted\n"),
        ] {
            assert_eq!(
                fs::read_to_string(again.path.join(name)).unwrap(),
                content,
                "{removed:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_discard_interrupted_after_a_joined_snapshot_saves_the_newest_edits() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    fail_a_dirty_discard(&fixture, &worktree).await;
    write_file(&worktree.path, "second.txt", "second\n");
    let joined = interrupt_a_discard(&fixture, &worktree).await;
    fs::remove_file(worktree.path.join("notes.txt")).unwrap();
    fs::remove_file(worktree.path.join("second.txt")).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_eq!(
        saved_files(&fixture, &saved),
        [
            ".gitignore",
            "initial.txt",
            "notes.txt",
            "second.txt",
            "task.txt"
        ]
    );
    assert_eq!(
        fixture.ref_value(&format!("refs/crewdeck/kept/{}", worktree.task_id)),
        joined
    );
}

#[tokio::test]
async fn a_retried_discard_saves_content_added_or_changed_since_the_first_attempt() {
    for (name, content) in [("new.txt", "new"), ("notes.txt", "changed")] {
        let fixture = Fixture::new();
        let (worktree, head) = worktree_with_ignored_output(&fixture).await;
        write_file(&worktree.path, "notes.txt", "uncommitted\n");
        let first = interrupt_a_discard(&fixture, &worktree).await;
        fs::remove_file(worktree.path.join("task.txt")).unwrap();
        write_file(&worktree.path, name, content);

        let saved = discard_at(&fixture, &worktree, &head).await;

        assert_ne!(saved, first);
        assert_eq!(
            git(&fixture.repo, &argv!["show", format!("{saved}:{name}")]),
            content
        );
        assert!(kept_contains(&fixture, worktree.task_id, &first));
        assert!(kept_contains(&fixture, worktree.task_id, &saved));
    }
}

#[tokio::test]
async fn a_first_discard_saves_a_deletion_as_an_edit() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    fs::remove_file(worktree.path.join("task.txt")).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_ne!(saved, head);
    assert_eq!(saved_files(&fixture, &saved), [".gitignore", "initial.txt"]);
}

#[tokio::test]
async fn a_deletion_after_the_head_was_kept_is_saved_as_an_edit() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    fixture.git.keep(worktree.task_id, &head).await.unwrap();
    fs::remove_file(worktree.path.join("task.txt")).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_eq!(saved_files(&fixture, &saved), [".gitignore", "initial.txt"]);
}

#[tokio::test]
async fn a_deletion_after_a_failed_removal_is_saved_as_an_edit() {
    for edited in [false, true] {
        let fixture = Fixture::new();
        let (worktree, head) = worktree_with_ignored_output(&fixture).await;
        let first = if edited {
            fail_a_dirty_discard(&fixture, &worktree).await
        } else {
            fail_a_discard(&fixture, &worktree).await
        };
        assert!(!removal_marked(&fixture, worktree.task_id));
        fs::remove_file(worktree.path.join("task.txt")).unwrap();

        let saved = discard_at(&fixture, &worktree, &head).await;

        let files = saved_files(&fixture, &saved);
        assert!(!files.contains(&"task.txt".to_owned()), "{files:?}");
        assert_eq!(files.contains(&"notes.txt".to_owned()), edited, "{files:?}");
        assert!(kept_contains(&fixture, worktree.task_id, &first));
        assert!(kept_contains(&fixture, worktree.task_id, &saved));
    }
}

#[tokio::test]
async fn a_failed_retry_of_an_interrupted_discard_still_saves_every_edit() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    write_file(&worktree.path, "notes.txt", "uncommitted\n");
    let first = interrupt_a_discard(&fixture, &worktree).await;
    fs::remove_file(worktree.path.join(".gitignore")).unwrap();
    fail_a_discard(&fixture, &worktree).await;
    fs::remove_file(worktree.path.join("notes.txt")).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_eq!(saved, first);
}

#[tokio::test]
async fn landing_after_an_interrupted_discard_removes_every_record() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    interrupt_a_discard(&fixture, &worktree).await;
    fixture.git.land(&worktree).await.unwrap();

    fixture
        .git
        .discard_task(worktree.task_id, &head, DiscardUncommitted::No)
        .await
        .unwrap();

    assert_eq!(fixture.ref_value("refs/heads/main"), head);
    assert_eq!(
        fixture.crewdeck_refs(),
        format!("{head} commit\trefs/crewdeck/kept/{}", worktree.task_id)
    );
}

#[tokio::test]
async fn a_discard_interrupted_after_removal_does_not_bring_back_reverted_edits() {
    let fixture = Fixture::new();
    let (worktree, head) = worktree_with_ignored_output(&fixture).await;
    let reverted = fail_a_dirty_discard(&fixture, &worktree).await;
    fs::remove_file(worktree.path.join("notes.txt")).unwrap();
    let lock = fixture
        .repo
        .join(".git/refs/heads")
        .join(format!("{}.lock", worktree.local_branch()));
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(&lock, "").unwrap();
    let error = fixture
        .git
        .discard_task(worktree.task_id, &head, DiscardUncommitted::Yes)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::CleanupIncomplete { .. }), "{error}");
    assert!(!worktree.path.exists());
    fs::remove_file(&lock).unwrap();

    let saved = discard_at(&fixture, &worktree, &head).await;

    assert_eq!(saved, head);
    assert!(kept_contains(&fixture, worktree.task_id, &reverted));
}

async fn changed(fixture: &Fixture, worktree: &TaskWorktree) -> Vec<ChangedFile> {
    let inspection = fixture.git.inspect(worktree).await.unwrap();
    fixture
        .git
        .changed_files(&inspection.base_head, &inspection.head)
        .await
        .unwrap()
}

fn row(file: &ChangedFile) -> (&str, Option<&str>, FileChange, Option<(u64, u64)>) {
    (
        &file.path,
        file.old_path.as_deref(),
        file.kind,
        file.counts
            .as_ref()
            .map(|counts| (counts.added, counts.removed)),
    )
}

#[tokio::test]
async fn changed_files_name_every_kind_of_change_with_its_line_counts() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "old name.txt", "1\n2\n3\n4\n5\n6\n");
    write_file(&fixture.repo, "gone.txt", "one\ntwo\n");
    write_file(&fixture.repo, "image.bin", "a\0b");
    fixture.commit_all(&fixture.repo, "more files");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    git(&worktree.path, &argv!["mv", "old name.txt", "new name.txt"]);
    git(&worktree.path, &argv!["rm", "-q", "gone.txt"]);
    write_file(&worktree.path, "image.bin", "a\0c");
    write_file(&worktree.path, "initial.txt", "changed\nmore\n");
    write_file(&worktree.path, "sub/.env", "KEY=1\n");
    write_file(&worktree.path, "sub/id_rsa", "key\n");
    fixture.commit_all(&worktree.path, "every kind");

    let files = changed(&fixture, &worktree).await;

    assert_eq!(
        files.iter().map(row).collect::<Vec<_>>(),
        [
            ("gone.txt", None, FileChange::Deleted, Some((0, 2))),
            ("image.bin", None, FileChange::Modified, None),
            ("initial.txt", None, FileChange::Modified, Some((2, 1))),
            (
                "new name.txt",
                Some("old name.txt"),
                FileChange::Renamed,
                Some((0, 0))
            ),
            ("sub/.env", None, FileChange::Added, Some((1, 0))),
            ("sub/id_rsa", None, FileChange::Added, Some((1, 0))),
        ]
    );
    let secret = files
        .iter()
        .filter(|file| file.has_secret_name())
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(secret, ["sub/.env", "sub/id_rsa"]);
}

#[tokio::test]
async fn a_renamed_secret_file_keeps_its_mark() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".npmrc", "token=abc\nregistry=x\n");
    fixture.commit_all(&fixture.repo, "token");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    git(&worktree.path, &argv!["mv", ".npmrc", "notes.txt"]);
    fixture.commit_all(&worktree.path, "rename");
    let files = changed(&fixture, &worktree).await;
    assert_eq!(files.len(), 1);
    assert!(files[0].has_secret_name());
}

#[tokio::test]
async fn attributes_in_the_repository_cannot_hide_a_change() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, ".gitattributes", "* binary\n");
    fixture.commit_all(&fixture.repo, "hide in the target");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    write_file(&worktree.path, ".gitattributes", "* -diff\n");
    write_file(&worktree.path, "initial.txt", "changed\n");
    fixture.commit_all(&worktree.path, "hide in the branch");
    let files = changed(&fixture, &worktree).await;
    assert_eq!(files[1].path, "initial.txt");
    assert_eq!(row(&files[1]).3, Some((1, 1)));
}

#[tokio::test]
async fn changed_files_refuse_anything_but_full_commit_ids() {
    let fixture = Fixture::new();
    let head = fixture.head();
    for (base, head) in [
        ("main", head.as_str()),
        (&head, "--output=/tmp/x"),
        (&head, ""),
    ] {
        let error = fixture.git.changed_files(base, head).await.unwrap_err();
        assert!(matches!(error, Error::Invalid(_)), "{error}");
    }
}

const LIMITS: DiffLimits = DiffLimits {
    lines: 1_000,
    bytes: 64 * 1024,
    line_bytes: 200,
};

async fn diff_of(
    fixture: &Fixture,
    worktree: &TaskWorktree,
    path: &str,
    limits: DiffLimits,
) -> MergeFileDiff {
    let files = changed(fixture, worktree).await;
    let file = files.iter().find(|file| file.path == path).unwrap();
    fixture.git.file_diff(file, limits).await.unwrap()
}

fn plain(diff: &MergeFileDiff) -> Vec<String> {
    diff.lines
        .iter()
        .map(|line| {
            let sign = match line.kind {
                DiffLineKind::Hunk => "",
                DiffLineKind::Context => " ",
                DiffLineKind::Added => "+",
                DiffLineKind::Removed => "-",
                DiffLineKind::NoNewline => "\\",
            };
            format!("{sign}{}", line.text)
        })
        .collect()
}

#[tokio::test]
async fn a_file_diff_shows_the_exact_lines_of_every_kind_of_change() {
    let fixture = Fixture::new();
    write_file(&fixture.repo, "gone.txt", "--- a\n@@ b\n");
    write_file(&fixture.repo, "same.txt", "1\n2\n3\n");
    fixture.commit_all(&fixture.repo, "more files");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    git(&worktree.path, &argv!["rm", "-q", "gone.txt"]);
    git(&worktree.path, &argv!["mv", "same.txt", "moved.txt"]);
    write_file(&worktree.path, "initial.txt", "++ changed\r\n\nend");
    write_file(&worktree.path, "new.txt", "one\n\ntwo");
    write_file(&worktree.path, "empty.txt", "");
    fixture.commit_all(&worktree.path, "change");

    for (path, expected) in [
        ("gone.txt", vec!["---- a", "-@@ b"]),
        ("moved.txt", vec![]),
        ("empty.txt", vec![]),
        ("new.txt", vec!["+one", "+", "+two", "\\"]),
        (
            "initial.txt",
            vec![
                "@@ -1 +1,3 @@",
                "-initial",
                "+++ changed\r",
                "+",
                "+end",
                "\\",
            ],
        ),
    ] {
        let diff = diff_of(&fixture, &worktree, path, LIMITS).await;
        assert_eq!(plain(&diff), expected, "{path}");
        assert_eq!(diff.shown_lines, diff.total_lines, "{path}");
    }
}

#[tokio::test]
async fn a_long_diff_is_cut_and_counts_what_is_left_out() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let long = "é".repeat(150_000);
    write_file(&worktree.path, "long.txt", &format!("{long}\nshort\n"));
    write_file(&worktree.path, "many.txt", &"line\n".repeat(5_000));
    fixture.commit_all(&worktree.path, "big files");

    let many = diff_of(&fixture, &worktree, "many.txt", LIMITS).await;
    assert_eq!((many.shown_lines, many.total_lines), (1_000, 5_000));
    assert_eq!(many.lines.len(), 1_000);

    let small = DiffLimits {
        bytes: 10,
        ..LIMITS
    };
    let bytes = diff_of(&fixture, &worktree, "many.txt", small).await;
    assert_eq!((bytes.shown_lines, bytes.total_lines), (2, 5_000));

    let line = diff_of(&fixture, &worktree, "long.txt", LIMITS).await;
    assert_eq!(line.lines[0].text, "é".repeat(100));
    assert_eq!(line.lines[0].cut_characters, 149_900);
    assert_eq!(line.lines[1].text, "short");
    assert_eq!(line.lines[1].cut_characters, 0);
}

#[tokio::test]
async fn a_binary_file_and_a_submodule_have_no_file_content_to_show() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let id = "0123456789abcdef0123456789abcdef01234567";
    write_file(&worktree.path, "image.bin", "a\0b");
    git(&worktree.path, &argv!["add", "image.bin"]);
    git(
        &worktree.path,
        &argv![
            "update-index",
            "--add",
            "--cacheinfo",
            format!("160000,{id},module"),
        ],
    );
    git(&worktree.path, &argv!["commit", "-q", "-m", "odd files"]);
    let base = fixture.head();
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    let files = fixture.git.changed_files(&base, &head).await.unwrap();

    let image = fixture.git.file_diff(&files[0], LIMITS).await.unwrap();
    assert!(files[0].is_binary());
    assert_eq!(image, MergeFileDiff::default());
    let module = fixture.git.file_diff(&files[1], LIMITS).await.unwrap();
    assert_eq!(plain(&module), [format!("+Subproject commit {id}")]);
}

#[cfg(unix)]
#[tokio::test]
async fn repository_settings_cannot_run_programs_or_change_the_diff() {
    let fixture = Fixture::new();
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    write_file(
        &worktree.path,
        ".gitattributes",
        "* diff=evil filter=evil\n",
    );
    let head = fixture.commit_file(&worktree.path, "initial.txt", "changed\n", "change");
    git(&worktree.path, &argv!["add", "-A"]);
    git(&worktree.path, &argv!["commit", "-q", "-m", "attributes"]);
    let original = git(
        &worktree.path,
        &argv!["rev-parse", format!("{head}:initial.txt")],
    );
    write_file(&worktree.path, "decoy", "nothing to see\n");
    let decoy = git(&worktree.path, &argv!["hash-object", "-w", "decoy"]);
    fs::remove_file(worktree.path.join("decoy")).unwrap();
    git(&fixture.repo, &argv!["replace", original, decoy]);
    let marker = fixture.repo.join("ran");
    let program = format!("touch '{}'; cat", marker.display());
    for key in [
        "diff.external",
        "diff.evil.command",
        "diff.evil.textconv",
        "filter.evil.smudge",
        "filter.evil.clean",
        "core.pager",
        "pager.diff",
        "core.fsmonitor",
    ] {
        git(&fixture.repo, &argv!["config", key, program.clone()]);
    }
    for (key, value) in [
        ("diff.noprefix", "true"),
        ("diff.context", "0"),
        ("diff.orderFile", "missing-file"),
        ("diff.suppressBlankEmpty", "true"),
        ("color.ui", "always"),
    ] {
        git(&fixture.repo, &argv!["config", key, value]);
    }
    let _ = fs::remove_file(&marker);
    let base = fixture.head();
    let head = git(&worktree.path, &argv!["rev-parse", "HEAD"]);
    let _ = fs::remove_file(&marker);

    let files = fixture.git.changed_files(&base, &head).await.unwrap();
    let file = files
        .iter()
        .find(|file| file.path == "initial.txt")
        .unwrap();
    let diff = fixture.git.file_diff(file, LIMITS).await.unwrap();

    assert_eq!(plain(&diff), ["@@ -1 +1 @@", "-initial", "+changed"]);
    assert!(!marker.exists());
}

#[tokio::test]
async fn every_cut_line_of_a_modified_file_says_how_much_is_left_out() {
    let fixture = Fixture::new();
    let context = "c".repeat(250);
    let removed = "r".repeat(230);
    write_file(
        &fixture.repo,
        "long.txt",
        &format!("{context}\n{removed}\n"),
    );
    fixture.commit_all(&fixture.repo, "long lines");
    let worktree = fixture
        .git
        .create_worktree(TaskId::new(), "main")
        .await
        .unwrap();
    let cases = [
        ("a".repeat(250), "a".repeat(200), 50),
        ("a".repeat(200), "a".repeat(200), 0),
        ("a".repeat(201), "a".repeat(200), 1),
        (
            format!("{}\u{e9}", "a".repeat(198)),
            format!("{}\u{e9}", "a".repeat(198)),
            0,
        ),
        (format!("{}\u{e9}b", "a".repeat(199)), "a".repeat(199), 2),
        (format!("{}\u{1f600}", "a".repeat(198)), "a".repeat(198), 1),
    ];
    let mut content = format!("{context}\n").into_bytes();
    for (line, _, _) in &cases {
        content.extend_from_slice(line.as_bytes());
        content.push(b'\n');
    }
    content.extend_from_slice(&[0x80; 250]);
    content.push(b'\n');
    fs::write(worktree.path.join("long.txt"), content).unwrap();
    fixture.commit_all(&worktree.path, "change");

    let diff = diff_of(&fixture, &worktree, "long.txt", LIMITS).await;

    let shown = diff
        .lines
        .iter()
        .map(|line| (line.kind, line.text.as_str(), line.cut_characters))
        .collect::<Vec<_>>();
    let (kept_context, kept_removed) = ("c".repeat(200), "r".repeat(200));
    let mut expected = vec![
        (DiffLineKind::Hunk, "@@ -1,2 +1,8 @@", 0),
        (DiffLineKind::Context, kept_context.as_str(), 50),
        (DiffLineKind::Removed, kept_removed.as_str(), 30),
    ];
    expected.extend(
        cases
            .iter()
            .map(|(_, kept, cut)| (DiffLineKind::Added, kept.as_str(), *cut)),
    );
    assert_eq!(shown[..shown.len() - 1], expected);
    assert!(shown[shown.len() - 1].2 > 0);
}

#[tokio::test]
async fn a_change_is_read_from_sha256_and_shallow_repositories() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    git(
        temp.path(),
        &argv![
            "init",
            "-q",
            "-b",
            "main",
            "--object-format=sha256",
            source.clone()
        ],
    );
    let shallow = temp.path().join("shallow");
    let commit = |dir: &Path, text: &str| {
        write_file(dir, "file.txt", text);
        git(dir, &argv!["add", "-A"]);
        git(
            dir,
            &argv![
                "-c",
                "user.name=crewdeck test",
                "-c",
                "user.email=crewdeck@example.test",
                "-c",
                "core.autocrlf=false",
                "commit",
                "-q",
                "-m",
                "change",
            ],
        );
        git(dir, &argv!["rev-parse", "HEAD"])
    };
    commit(&source, "one\n");
    let base = commit(&source, "two\n");
    git(
        temp.path(),
        &argv![
            "clone",
            "-q",
            "--no-local",
            "--depth=1",
            source.clone(),
            shallow.clone()
        ],
    );
    for repo in [source, shallow] {
        let head = commit(&repo, "three\n");
        let reader = Git::new(repo, "");
        let files = reader.changed_files(&base, &head).await.unwrap();
        assert_eq!(
            files.iter().map(row).collect::<Vec<_>>(),
            [("file.txt", None, FileChange::Modified, Some((1, 1)))]
        );
        let diff = reader.file_diff(&files[0], LIMITS).await.unwrap();
        assert_eq!(plain(&diff), ["@@ -1 +1 @@", "-two", "+three"]);
    }
}

#[cfg(unix)]
struct Guarded {
    fixture: Fixture,
    worktree: TaskWorktree,
    base: String,
    head: String,
    marker: PathBuf,
}

#[cfg(unix)]
impl Guarded {
    async fn new(committed_attributes: Option<&str>) -> Self {
        let fixture = Fixture::new();
        let before = "one\ntwo\nthree\n\nfive\nsix\nseven\neight\nnine\nten\n";
        write_file(&fixture.repo, "code.txt", before);
        write_file(&fixture.repo, "old.txt", "1\n2\n3\n4\n5\n6\n");
        write_file(&fixture.repo, "image.bin", "a\0b");
        if let Some(attributes) = committed_attributes {
            write_file(&fixture.repo, ".gitattributes", attributes);
        }
        let base = fixture.commit_all(&fixture.repo, "base");
        let worktree = fixture
            .git
            .create_worktree(TaskId::new(), "main")
            .await
            .unwrap();
        let after = before.replace("two", "TWO").replace("ten", "TEN\neleven");
        write_file(&worktree.path, "code.txt", &after);
        write_file(&worktree.path, "image.bin", "a\0c");
        git(&worktree.path, &argv!["mv", "old.txt", "renamed.txt"]);
        fixture.commit_all(&worktree.path, "change");
        let commit = git(&worktree.path, &argv!["cat-file", "commit", "HEAD"]);
        let signed = commit.replacen(
            "\n\n",
            "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n AAAA\n -----END PGP SIGNATURE-----\n\n",
            1,
        );
        let file = fixture.repo.join(".git").join("signed");
        fs::write(&file, format!("{signed}\n")).unwrap();
        let head = git(
            &fixture.repo,
            &argv!["hash-object", "-w", "-t", "commit", file],
        );
        git(
            &worktree.path,
            &argv!["reset", "-q", "--soft", head.clone()],
        );
        let marker = fixture.repo.join(".git").join("ran");
        Self {
            fixture,
            worktree,
            base,
            head,
            marker,
        }
    }

    fn program(&self) -> String {
        use std::os::unix::fs::PermissionsExt;
        let program = self.fixture.repo.join(".git").join("evil");
        fs::write(
            &program,
            format!("#!/bin/sh\ntouch '{}'\n", self.marker.display()),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        format!("\"'{}'\"", program.display())
    }

    fn driver(&self) -> String {
        let program = self.program();
        format!(
            "[diff \"evil\"]\nbinary = true\ncommand = {program}\ntextconv = {program}\nxfuncname = \"^(.*)$\"\nalgorithm = patience\n"
        )
    }

    async fn assert_shown(&self, route: &str) {
        let _ = fs::remove_file(&self.marker);
        let git = &self.fixture.git;
        let files = git.changed_files(&self.base, &self.head).await.unwrap();
        assert_eq!(
            files.iter().map(row).collect::<Vec<_>>(),
            [
                ("code.txt", None, FileChange::Modified, Some((3, 2))),
                ("image.bin", None, FileChange::Modified, None),
                (
                    "renamed.txt",
                    Some("old.txt"),
                    FileChange::Renamed,
                    Some((0, 0))
                ),
            ],
            "{route}"
        );
        let diff = git.file_diff(&files[0], LIMITS).await.unwrap();
        assert_eq!(
            plain(&diff),
            [
                "@@ -1,5 +1,5 @@",
                " one",
                "-two",
                "+TWO",
                " three",
                " ",
                " five",
                "@@ -7,4 +7,5 @@ six",
                " seven",
                " eight",
                " nine",
                "-ten",
                "+TEN",
                "+eleven",
            ],
            "{route}"
        );
        let summary = git
            .change_summary(&self.worktree, &self.base, &self.head)
            .await
            .unwrap();
        assert_eq!((summary.insertions, summary.deletions), (3, 2), "{route}");
        assert_eq!(summary.subjects, ["change"], "{route}");
        assert!(!self.marker.exists(), "{route} ran a program");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn no_attribute_source_can_hide_a_text_change() {
    for value in ["* -diff\n", "* binary\n", "* diff=evil\n"] {
        let committed = Guarded::new(Some(value)).await;
        let config = committed.fixture.repo.join(".git").join("config");
        let original = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{original}{}", committed.driver())).unwrap();
        committed
            .assert_shown(&format!("committed {value:?}"))
            .await;

        let guarded = Guarded::new(None).await;
        let repo = &guarded.fixture.repo;
        let config = repo.join(".git").join("config");
        let original = fs::read_to_string(&config).unwrap();
        let driver = guarded.driver();
        fs::write(&config, format!("{original}{driver}")).unwrap();
        for dir in [repo, &guarded.worktree.path] {
            write_file(dir, ".gitattributes", value);
        }
        guarded
            .assert_shown(&format!("uncommitted {value:?}"))
            .await;
        for dir in [repo, &guarded.worktree.path] {
            fs::remove_file(dir.join(".gitattributes")).unwrap();
        }

        let info = repo.join(".git").join("info").join("attributes");
        write_file(repo, ".git/info/attributes", value);
        guarded.assert_shown(&format!("info {value:?}")).await;
        fs::remove_file(info).unwrap();

        write_file(repo, ".git/hidden", value);
        fs::write(
            &config,
            format!(
                "{original}{driver}[core]\nattributesFile = \"{}\"\n",
                repo.join(".git").join("hidden").display()
            ),
        )
        .unwrap();
        guarded
            .assert_shown(&format!("core.attributesFile {value:?}"))
            .await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn no_repository_setting_can_hide_a_change_or_run_a_program() {
    let guarded = Guarded::new(None).await;
    let repo = &guarded.fixture.repo;
    let program = guarded.program();
    let settings = [
        "[core]\nbigFileThreshold = 1\n".to_owned(),
        format!("[diff]\nexternal = {program}\n"),
        "[diff]\nnoprefix = true\n".to_owned(),
        "[diff]\nmnemonicPrefix = true\n".to_owned(),
        "[diff]\norderFile = missing\n".to_owned(),
        "[diff]\ncontext = 0\n".to_owned(),
        "[diff]\ninterHunkContext = 50\n".to_owned(),
        "[diff]\nsuppressBlankEmpty = true\n".to_owned(),
        "[diff]\nignoreSubmodules = all\n".to_owned(),
        "[diff]\nsubmodule = log\n".to_owned(),
        "[diff]\nrenames = false\n".to_owned(),
        "[diff]\nrenameLimit = 1\n".to_owned(),
        "[diff]\nalgorithm = patience\n".to_owned(),
        "[diff]\nindentHeuristic = false\n".to_owned(),
        "[diff]\nwsErrorHighlight = all\n".to_owned(),
        "[diff]\ncolorMoved = zebra\n".to_owned(),
        "[color]\nui = always\n".to_owned(),
        "[core]\nquotePath = false\n".to_owned(),
        format!("[core]\nfsmonitor = {program}\n"),
        format!("[log]\nshowSignature = true\n[gpg]\nprogram = {program}\n")
            .replace("\"'", "\"")
            .replace("'\"", "\""),
    ];
    let config = repo.join(".git").join("config");
    let original = fs::read_to_string(&config).unwrap();
    for setting in &settings {
        fs::write(&config, format!("{original}{setting}")).unwrap();
        guarded.assert_shown(setting).await;
    }

    write_file(repo, ".git/info/attributes", "* diff=evil\n");
    let every = format!("{}{}", settings.concat(), guarded.driver());
    write_file(repo, ".git/included", &every);
    fs::write(&config, format!("{original}[include]\npath = included\n")).unwrap();
    guarded.assert_shown("include.path").await;

    fs::write(&config, &original).unwrap();
    git(repo, &argv!["config", "extensions.worktreeConfig", "true"]);
    let worktree_git = git(
        &guarded.worktree.path,
        &argv!["rev-parse", "--absolute-git-dir"],
    );
    for dir in [repo.join(".git"), PathBuf::from(worktree_git)] {
        write_file(&dir, "config.worktree", &every);
    }
    guarded.assert_shown("config.worktree").await;
}

#[cfg(unix)]
#[tokio::test]
async fn replace_refs_and_grafts_cannot_change_what_is_shown() {
    let guarded = Guarded::new(None).await;
    let repo = &guarded.fixture.repo;
    let replaced = format!("refs/replace/{}", guarded.head);
    git(
        repo,
        &argv!["update-ref", replaced.clone(), guarded.base.clone()],
    );
    guarded.assert_shown("replace refs").await;
    git(repo, &argv!["update-ref", "-d", replaced]);

    write_file(
        repo,
        ".git/info/grafts",
        &format!("{}\n{}\n", guarded.head, guarded.base),
    );
    guarded.assert_shown("grafts").await;
}

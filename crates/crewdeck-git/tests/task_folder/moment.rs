use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crewdeck_git::{DiscardUncommitted, Error, SyncOutcome};
use crewdeck_types::{SavedStart, TaskId};

use super::support::*;

const STATE: &str = "CREWDECK_TEST_LATE_CHANGE";

const GIT: &str = r#"#!/bin/sh
state=$CREWDECK_TEST_LATE_CHANGE
[ -e "$state/on" ] || exec "$CREWDECK_TEST_GIT" "$@"
MOMENT="$1 $2"
export MOMENT
if [ "$1 $2" = "config --list" ] || [ "$1" = ls-files ]; then
    "$state/early" "$1"
else
    "$state/late" "$1"
fi
exec "$CREWDECK_TEST_GIT" "$@"
"#;

struct LateChange {
    state: PathBuf,
}

impl LateChange {
    fn new(test: &str) -> Option<Self> {
        if let Some(state) = std::env::var_os(STATE) {
            return Some(Self::start(state.into()));
        }
        let path = std::env::var_os("PATH").unwrap();
        let real = std::env::split_paths(&path)
            .map(|folder| folder.join("git"))
            .find(|git| git.is_file())
            .unwrap();
        let state = tempfile::tempdir().unwrap();
        program(state.path(), "tools/git", GIT);
        write(state.path(), "user", "");
        let tools = std::iter::once(state.path().join("tools"));
        let path = std::env::join_paths(tools.chain(std::env::split_paths(&path))).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("PATH", path)
            .env("CREWDECK_TEST_GIT", real)
            .env("GIT_CONFIG_GLOBAL", state.path().join("user"))
            .env(STATE, state.path())
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}{errors}");
        assert!(text.contains("1 passed"), "{text}{errors}");
        None
    }

    fn start(state: PathBuf) -> Self {
        let late = Self { state };
        late.set("", "");
        late
    }

    fn set(&self, early: &str, late: &str) {
        program(&self.state, "early", &format!("#!/bin/sh\n{early}\n"));
        program(&self.state, "late", &format!("#!/bin/sh\n{late}\n"));
    }

    async fn during<T>(&self, work: impl Future<Output = T>) -> (T, String) {
        let ran = self.state.join("ran");
        let _ = fs::remove_file(&ran);
        write(&self.state, "on", "");
        let done = work.await;
        fs::remove_file(self.state.join("on")).unwrap();
        let early = Command::new(self.state.join("early")).status().unwrap();
        assert!(early.success());
        (done, fs::read_to_string(ran).unwrap_or_default())
    }

    async fn quiet<T>(
        &self,
        step: &str,
        work: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let (done, ran) = self.during(work).await;
        assert_eq!(ran, "", "a filter that was not checked ran: {step}");
        done
    }
}

fn program(dir: &Path, name: &str, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(dir, name, text);
    fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o755)).unwrap();
}

fn plain_git(dir: &Path, args: &[&str]) {
    let status = Command::new("git").current_dir(dir).args(args).status();
    assert!(status.unwrap().success(), "{args:?}");
}

fn changed_earlier(dir: &Path, relative: &str) {
    let earlier = SystemTime::now() - Duration::from_mins(1);
    let file = fs::File::options()
        .write(true)
        .open(dir.join(relative))
        .unwrap();
    file.set_modified(earlier).unwrap();
}

fn add_late_filter(late: &LateChange, fixture: &Fixture, place: &str) {
    write(&fixture.repo, ".gitattributes", "*.txt filter=late\n");
    commit(&fixture.repo, "rules");
    git(
        &fixture.repo,
        &["config", "extensions.worktreeConfig", "true"],
    );
    let state = late.state.display();
    program(
        &late.state,
        "filter",
        &format!("#!/bin/sh\necho \"$MOMENT\" >> '{state}/ran'\nexec cat\n"),
    );
    write(
        &late.state,
        "added",
        &format!("[filter \"late\"]\n\tclean = '{state}/filter'\n\tsmudge = '{state}/filter'\n"),
    );
    let include = format!("[include]\n\tpath = {state}/included\n");
    write(&late.state, "include", &include);
    write(&late.state, "included", "");
    let project = fixture.repo.join(".git/config");
    let project = project.to_string_lossy();
    match place {
        "project" => write(
            Path::new("/"),
            &project[1..],
            &(fs::read_to_string(&*project).unwrap() + &include),
        ),
        "user" => write(&late.state, "user", &include),
        _ => {}
    }
    let folders = if place == "folder" {
        format!(
            "for own in \"{}/.git/worktrees\"/*/; do\n[ ! -d \"$own\" ] || cp '{state}/include' \"$own/config.worktree\"\ndone",
            fixture.repo.display()
        )
    } else {
        String::new()
    };
    late.set(
        &format!("{folders}\n: > '{state}/included'"),
        &format!("{folders}\ncp '{state}/added' '{state}/included'"),
    );
}

async fn use_every_covered_call(late: &LateChange, place: &str) {
    let fixture = Fixture::new();
    add_late_filter(late, &fixture, place);
    let git_calls = &fixture.git;
    let is_shared = place != "folder";

    let (task, ran) = late.during(fixture.task()).await;
    assert_eq!(!ran.is_empty(), is_shared, "new folder from main: {ran}");
    let path = &task.path;
    write(path, "one.txt", "one\n");
    commit(path, "one");
    let other = git_calls.create_worktree(TaskId::new(), &task.branch);
    let other = late.quiet("new folder", other).await.unwrap();
    assert_eq!(read(&other.path, "one.txt"), "one\n");
    let (_, ran) = late
        .during(async { plain_git(&other.path, &["hash-object", "one.txt"]) })
        .await;
    assert_ne!(ran, "", "the filter was not there after the check: {place}");

    changed_earlier(path, "work.txt");
    let looked = late.quiet("look", git_calls.inspect(&task)).await;
    looked.unwrap();
    let base = head(&fixture.repo);
    let own_head = head(path);
    let summary = git_calls.change_summary(&task, &base, &own_head);
    late.quiet("summary", summary).await.unwrap();
    let ignored = git_calls.has_ignored_files(path);
    late.quiet("ignored files", ignored).await.unwrap();
    let origin = fixture.add_origin();
    let start = git_calls.change_start_on_origin("main", &own_head, true);
    let start = late.quiet("start of the change", start).await.unwrap();
    assert_eq!(start.as_ref(), Some(&base));
    changed_earlier(path, "work.txt");
    let pushed = git_calls.push_task_branch(&task, &own_head);
    late.quiet("push", pushed).await.unwrap();
    assert_eq!(git(&origin, &["rev-parse", &task.branch]), own_head);
    let next = child_commit(&fixture.repo, &own_head);
    changed_earlier(path, "work.txt");
    let synced = git_calls.apply_task_branch(&task, &next, &[]);
    let synced = late.quiet("cloud work", synced).await.unwrap();
    assert_eq!(synced, SyncOutcome::Updated { head: next.clone() });

    let review = git_calls.create_review_checkout("review", &next);
    let review = late.quiet("review checkout", review).await.unwrap();
    changed_earlier(&review, "work.txt");
    let material = git_calls.review_material(&review, "main", &next, "review");
    late.quiet("review", material).await.unwrap();
    let removed = git_calls.remove_review_checkout(&review);
    late.quiet("review removal", removed).await.unwrap();

    write(path, "unfinished.txt", "unfinished\n");
    changed_earlier(path, "work.txt");
    let valid = git_calls.validate_discard(task.task_id, &next);
    late.quiet("discard check", valid).await.unwrap();
    let report = git_calls.discard_task(task.task_id, &next, DiscardUncommitted::Yes);
    let report = late.quiet("discard", report).await.unwrap();
    let saved = SavedStart {
        from_task_id: task.task_id,
        base: "main".to_owned(),
        head: next,
        start: report.saved_head,
    };
    let again = git_calls.create_worktree_from_saved(TaskId::new(), &saved);
    let (again, ran) = late.during(again).await;
    let again = again.unwrap();
    assert_eq!(read(&again.path, "unfinished.txt"), "unfinished\n");
    assert!(
        ran.lines().all(|call| is_shared && call == "worktree add"),
        "start again: {ran}"
    );
    changed_earlier(&again.path, "work.txt");
    let discarded = git_calls.discard(&again, DiscardUncommitted::No);
    late.quiet("discard without edits", discarded)
        .await
        .unwrap();

    let done = fixture.task().await;
    write(&done.path, "two.txt", "two\n");
    let done_head = commit(&done.path, "two");
    let second = fixture.root().join("second");
    git(&fixture.repo, &["switch", "-q", "-c", "elsewhere"]);
    let add = ["worktree", "add", "-q", &second.to_string_lossy(), "main"];
    git(&fixture.repo, &add);
    changed_earlier(&second, "work.txt");
    let landed = late.quiet("landing", git_calls.land(&done)).await;
    assert_eq!(landed.unwrap().base_after, done_head);
    assert_eq!(read(&second, "two.txt"), "two\n");
    assert_eq!(copies_of_settings(&fixture), 0);
}

#[tokio::test]
async fn a_filter_added_to_the_folder_after_the_check_never_runs() {
    let test = "moment::a_filter_added_to_the_folder_after_the_check_never_runs";
    if let Some(late) = LateChange::new(test) {
        use_every_covered_call(&late, "folder").await;
    }
}

#[tokio::test]
async fn a_filter_added_to_the_project_after_the_check_never_runs_in_a_task_folder() {
    let test = "moment::a_filter_added_to_the_project_after_the_check_never_runs_in_a_task_folder";
    if let Some(late) = LateChange::new(test) {
        use_every_covered_call(&late, "project").await;
    }
}

#[tokio::test]
async fn a_filter_added_to_the_users_settings_after_the_check_never_runs_in_a_task_folder() {
    let test =
        "moment::a_filter_added_to_the_users_settings_after_the_check_never_runs_in_a_task_folder";
    if let Some(late) = LateChange::new(test) {
        use_every_covered_call(&late, "user").await;
    }
}

#[tokio::test]
async fn a_push_checks_the_task_folder_with_a_copy_and_signs_in_with_the_users_settings() {
    let test =
        "moment::a_push_checks_the_task_folder_with_a_copy_and_signs_in_with_the_users_settings";
    let Some(late) = LateChange::new(test) else {
        return;
    };
    let fixture = Fixture::new();
    let task = fixture.task().await;
    write(&task.path, "one.txt", "one\n");
    let task_head = commit(&task.path, "one");
    let origin = fixture.add_origin();
    let url = format!("ssh://example.invalid{}", origin.display());
    quiet_git(&fixture.repo, &["config", "remote.origin.url", &url]);
    let state = late.state.display();
    program(
        &late.state,
        "ssh",
        &format!(
            "#!/bin/sh\nfor asked; do :; done\necho \"${{asked%% *}}\" >> '{state}/signed-in'\neval \"exec \\\"$CREWDECK_TEST_GIT\\\" ${{asked#git-}}\"\n"
        ),
    );
    let user = format!("[core]\n\tsshCommand = '{state}/ssh'\n");
    write(&late.state, "user", &user);
    let note = format!("echo \"$1|$GIT_WORK_TREE|$GIT_COMMON_DIR\" >> '{state}/ran'");
    late.set(&note, &note);

    let push = fixture.git.push_task_branch(&task, &task_head);
    let (pushed, calls) = late.during(push).await;

    pushed.unwrap();
    assert_eq!(git(&origin, &["rev-parse", &task.branch]), task_head);
    let mut in_task_folder = 0;
    let mut with_a_remote = Vec::new();
    for call in calls.lines() {
        let parts: Vec<_> = call.splitn(3, '|').collect();
        let [command, folder, git_data] = parts[..] else {
            unreachable!("{call}")
        };
        if !folder.is_empty() && command != "config" {
            assert!(git_data.contains("git-settings"), "{call}");
            in_task_folder += 1;
        }
        if command == "fetch" || command == "push" {
            assert_eq!((folder, git_data), ("", ""), "{call}");
            with_a_remote.push(command);
        }
    }
    assert!(in_task_folder > 0, "{calls}");
    assert_eq!(with_a_remote, ["fetch", "push"], "{calls}");
    assert_eq!(
        fs::read_to_string(late.state.join("signed-in")).unwrap(),
        "git-upload-pack\ngit-receive-pack\n"
    );
    assert_eq!(copies_of_settings(&fixture), 0);
}

#[tokio::test]
async fn a_repository_put_into_a_task_folder_after_the_check_runs_nothing() {
    let test = "moment::a_repository_put_into_a_task_folder_after_the_check_runs_nothing";
    let Some(late) = LateChange::new(test) else {
        return;
    };
    let fixture = Fixture::new();
    let task = fixture.task().await;
    let path = &task.path;
    let nested = path.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    write(&nested, "work.txt", "nested\n");
    let commit_of_nested = commit(&nested, "nested");
    let filter = late.state.join("filter");
    let log = format!("echo ran >> '{}'", late.state.join("ran").display());
    program(
        &late.state,
        "filter",
        &format!("#!/bin/sh\n{log}\nexec cat\n"),
    );
    let filter = format!("'{}'", filter.display());
    git(&nested, &["config", "filter.own.clean", &filter]);
    write(&nested, ".git/info/attributes", "* filter=own\n");
    changed_earlier(&nested, "work.txt");
    let entry = format!("160000,{commit_of_nested},nested");
    let add_entry = ["update-index", "--add", "--cacheinfo", &entry];
    git(path, &add_entry);
    let (_, ran) = late
        .during(async { plain_git(path, &["add", "--all"]) })
        .await;
    assert_ne!(ran, "", "plain Git does not use the nested repository");

    let own = "env -u GIT_INDEX_FILE -u GIT_DIR -u GIT_WORK_TREE -u GIT_COMMON_DIR \"$CREWDECK_TEST_GIT\"";
    let away = fixture.root().join("nested");
    let (path_text, away) = (path.display(), away.display());
    late.set(
        &format!(
            "[ ! -d '{path_text}/nested' ] || mv '{path_text}/nested' '{away}'\n{own} -C '{path_text}' update-index --force-remove nested"
        ),
        &format!(
            "[ ! -d '{away}' ] || mv '{away}' '{path_text}/nested'\n{own} -C '{path_text}' update-index --add --cacheinfo {entry}"
        ),
    );
    write(path, "work.txt", "unfinished\n");
    let looked = late.quiet("look", fixture.git.inspect(&task)).await;
    looked.unwrap();
    let own_head = head(path);
    let next = child_commit(&fixture.repo, &own_head);
    let synced = fixture.git.apply_task_branch(&task, &next, &[]);
    let _ = late.quiet("cloud work", synced).await;
    let own_head = head(path);
    let discarded = fixture
        .git
        .discard_task(task.task_id, &own_head, DiscardUncommitted::Yes);
    let _ = late.quiet("discard", discarded).await;
}

#[tokio::test]
async fn no_copy_of_settings_is_left_after_a_failure_or_a_quit() {
    if !with_git_lfs("moment::no_copy_of_settings_is_left_after_a_failure_or_a_quit") {
        return;
    }
    let fixture = Fixture::new();
    use_git_lfs(&fixture);
    write(&fixture.repo, ".gitattributes", "*.bin filter=lfs\n");
    commit(&fixture.repo, "rules");
    let task = fixture.task().await;
    let refused = fixture
        .git
        .apply_task_branch(&task, &"0".repeat(40), &[])
        .await;
    assert!(refused.is_err());
    assert_eq!(copies_of_settings(&fixture), 0);

    write(&task.path, "big.bin", "wait\n");
    let start = head(&task.path);
    let worktrees = fixture.git.worktrees();
    let git = fixture.git.clone();
    let id = task.task_id;
    let discard =
        tokio::spawn(async move { git.discard_task(id, &start, DiscardUncommitted::Yes).await });
    let mut seen = 0;
    let started = SystemTime::now();
    while seen < 20 && started.elapsed().unwrap() < Duration::from_secs(20) {
        seen = if copies_of_settings(&fixture) == 0 {
            0
        } else {
            seen + 1
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(seen, 20, "no call waited for the filter");
    crewdeck_git::remove_unused_settings(worktrees).unwrap();
    assert_eq!(copies_of_settings(&fixture), 1);

    let quit = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        discard.abort();
        discard.await.unwrap_err()
    };
    let left = async {
        crewdeck_git::end_checked_calls(worktrees).await;
        copies_of_settings(&fixture)
    };
    let (ended, left) = tokio::join!(quit, left);

    assert!(ended.is_cancelled());
    assert_eq!(left, 0);
}

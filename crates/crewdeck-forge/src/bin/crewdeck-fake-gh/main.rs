use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Debug, thiserror::Error)]
enum FakeError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("fixture usage error: {0}")]
    Usage(String),
}

type FakeResult<T> = Result<T, FakeError>;

struct Invocation {
    state_path: PathBuf,
    log_path: PathBuf,
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct InvocationConfig {
    state: PathBuf,
    log: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FixtureState {
    #[serde(default)]
    prs: Vec<Value>,
    #[serde(default = "default_next_number")]
    next_number: u64,
    #[serde(default)]
    head: String,
    #[serde(default)]
    check_template: Option<Vec<Value>>,
    #[serde(default = "default_mergeable")]
    mergeable: String,
    #[serde(default = "default_merge_state")]
    merge_state_status: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    remote: Option<PathBuf>,
    #[serde(default)]
    rules: Map<String, Value>,
    #[serde(default)]
    fail: BTreeMap<String, String>,
    #[serde(default)]
    merge_mode: MergeMode,
    #[serde(default = "default_hang_seconds")]
    hang_seconds: u64,
    #[serde(default)]
    squashes_on_remote: bool,
    #[serde(default)]
    foreign_change_after_merge: bool,
    #[serde(default)]
    refused_merges: Vec<u64>,
    #[serde(default)]
    base_moving_answers: u64,
    #[serde(default)]
    moved_under_merges: Vec<u64>,
    #[serde(default)]
    undecided_views: u64,
    #[serde(default)]
    undecided_views_after_merge: u64,
    #[serde(default)]
    create_answer_lost: bool,
    #[serde(default)]
    create_hangs: bool,
    #[serde(default)]
    auth_error: Option<String>,
    #[serde(default)]
    views_left: Option<u64>,
    #[serde(default)]
    repository: Value,
    #[serde(default = "default_account")]
    account: String,
    #[serde(default)]
    gists: Vec<Value>,
    #[serde(default)]
    gist_mode: GistMode,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum GistMode {
    #[default]
    Works,
    CreatesButAnswerIsLost,
    AnswerIsLost,
    AnswersAreLost,
    DeleteIsHidden,
    CreatesSlowly,
    CreatesWhenReleased,
    AnswerHasNoAddress,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum MergeMode {
    #[default]
    Merges,
    MergesButAnswerIsLost,
    AnswerIsLost,
    MergesLate,
    MergesThenHangs,
    AcceptsWithoutMerging,
    AcceptsAndMoves,
    HangsWithoutMerging,
    MergedElsewhereFirst,
}

fn default_next_number() -> u64 {
    1
}

fn default_hang_seconds() -> u64 {
    20
}

fn default_account() -> String {
    "octo-tester".to_owned()
}

fn default_mergeable() -> String {
    "MERGEABLE".to_owned()
}

fn default_merge_state() -> String {
    "CLEAN".to_owned()
}

fn main() -> FakeResult<()> {
    let code = run()?;
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn run() -> FakeResult<i32> {
    let invocation = invocation()?;
    let args = invocation.args;
    append_log(&invocation.log_path, &json!({ "args": args }))?;
    let mut state: FixtureState =
        serde_json::from_str(&std::fs::read_to_string(&invocation.state_path)?)?;
    if let Some(error) = &state.auth_error {
        eprintln!("{error}");
        return Ok(1);
    }
    follow_remote(&mut state)?;
    if let Some(error) = args
        .get(..2)
        .and_then(|name| state.fail.get(&name.join(" ")))
    {
        eprintln!("{error}");
        return Ok(1);
    }
    match args
        .first()
        .map(String::as_str)
        .zip(args.get(1).map(String::as_str))
    {
        Some(("pr", "list")) => list(&args, &state),
        Some(("pr", "create")) => create(&args, &invocation.state_path, &mut state),
        Some(("pr", "view")) => view(&args, &invocation.state_path, &mut state),
        Some(("pr", "ready")) => change_pr(&args, &invocation.state_path, &mut state, |pr| {
            pr["isDraft"] = Value::from(false);
        }),
        Some(("pr", "close")) => change_pr(&args, &invocation.state_path, &mut state, |pr| {
            pr["state"] = Value::from("CLOSED");
        }),
        Some(("pr", "merge")) => merge(&args, &invocation.state_path, &mut state),
        Some(("repo", "view")) => repository(&state),
        Some(("api", "graphql")) => merge_snapshot(&args, &state),
        Some(("api", "user")) => {
            println!("{}", json!({ "login": state.account }));
            Ok(0)
        }
        Some(("api", path)) if path.starts_with("gists") => {
            gists(path, &args, &invocation.state_path, &mut state)
        }
        _ => {
            eprintln!("unsupported fixture command: {}", args.join(" "));
            Ok(2)
        }
    }
}

fn invocation() -> FakeResult<Invocation> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.len() >= 4 && argv[0] == "--state" && argv[2] == "--log" {
        return Ok(Invocation {
            state_path: PathBuf::from(&argv[1]),
            log_path: PathBuf::from(&argv[3]),
            args: argv.iter().skip(4).cloned().collect(),
        });
    }
    let executable = std::env::current_exe()?;
    let Some(directory) = executable.parent() else {
        return Err(FakeError::Usage(
            "fake gh executable has no parent directory".to_owned(),
        ));
    };
    let config: InvocationConfig = serde_json::from_str(&std::fs::read_to_string(
        directory.join("crewdeck-fake-gh-config.json"),
    )?)?;
    Ok(Invocation {
        state_path: config.state,
        log_path: config.log,
        args: argv,
    })
}

fn repository(state: &FixtureState) -> FakeResult<i32> {
    let mut repository = json!({ "visibility": "PRIVATE", "viewerPermission": "ADMIN" });
    if let Some(changes) = state.repository.as_object() {
        for (name, value) in changes {
            repository[name] = value.clone();
        }
    }
    println!("{repository}");
    Ok(0)
}

fn list(args: &[String], state: &FixtureState) -> FakeResult<i32> {
    let Some(branch) = value_after(args, "--head") else {
        return Err(FakeError::Usage("pr list missing --head".to_owned()));
    };
    let base = value_after(args, "--base");
    let prs = state
        .prs
        .iter()
        .filter(|pr| {
            pr.get("headRefName").and_then(Value::as_str) == Some(branch)
                && pr.get("state").and_then(Value::as_str) == Some("OPEN")
                && base
                    .is_none_or(|base| pr.get("baseRefName").and_then(Value::as_str) == Some(base))
        })
        .cloned()
        .collect::<Vec<_>>();
    println!("{}", serde_json::to_string(&prs)?);
    Ok(0)
}

fn create(args: &[String], state_path: &Path, state: &mut FixtureState) -> FakeResult<i32> {
    std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()?;
    let Some(base) = value_after(args, "--base") else {
        return Err(FakeError::Usage("pr create missing --base".to_owned()));
    };
    let Some(branch) = value_after(args, "--head") else {
        return Err(FakeError::Usage("pr create missing --head".to_owned()));
    };
    let Some(title) = value_after(args, "--title") else {
        return Err(FakeError::Usage("pr create missing --title".to_owned()));
    };
    if state.prs.iter().any(|pr| {
        pr.get("headRefName").and_then(Value::as_str) == Some(branch)
            && pr.get("baseRefName").and_then(Value::as_str) == Some(base)
            && pr.get("state").and_then(Value::as_str) == Some("OPEN")
            && pr.get("isCrossRepository").and_then(Value::as_bool) == Some(false)
    }) {
        eprintln!("a pull request for branch {branch} already exists");
        return Ok(1);
    }
    let new_commits = format!("refs/heads/{base}..refs/heads/{branch}");
    if state.remote.is_some()
        && branch_head(state, base)?.is_some()
        && branch_head(state, branch)?.is_some()
        && remote_git(state, &["rev-list", "--count", &new_commits])? == "0"
    {
        eprintln!(
            "pull request create failed: GraphQL: No commits between {base} and {branch} (createPullRequest)"
        );
        return Ok(1);
    }
    let number = state.next_number;
    state.next_number += 1;
    let url = format!("https://github.com/acme/demo/pull/{number}");
    let checks = state.check_template.clone().unwrap_or_else(|| {
        vec![json!({
            "__typename": "CheckRun",
            "name": "test",
            "status": "COMPLETED",
            "conclusion": "SUCCESS",
            "detailsUrl": "https://github.com/checks/test"
        })]
    });
    let head = branch_head(state, branch)?.unwrap_or_else(|| state.head.clone());
    let pr = json!({
        "number": number,
        "url": url,
        "title": title,
        "state": "OPEN",
        "isDraft": state.is_draft || args.iter().any(|arg| arg == "--draft"),
        "body": value_after(args, "--body"),
        "label": value_after(args, "--label"),
        "assignee": value_after(args, "--assignee"),
        "mergeable": state.mergeable,
        "mergeStateStatus": state.merge_state_status,
        "headRefName": branch,
        "headRefOid": head,
        "baseRefName": base,
        "isCrossRepository": false,
        "statusCheckRollup": checks,
    });
    state.prs.push(pr.clone());
    save(state_path, state)?;
    if state.create_hangs {
        std::thread::sleep(std::time::Duration::from_secs(20));
    }
    if state.create_answer_lost {
        return Ok(lost_answer());
    }
    println!("{}", pr["url"].as_str().unwrap_or_default());
    Ok(0)
}

fn change_pr(
    args: &[String],
    state_path: &Path,
    state: &mut FixtureState,
    change: impl FnOnce(&mut Value),
) -> FakeResult<i32> {
    let Some(key) = args.get(2) else {
        return Err(FakeError::Usage("pr change missing target".to_owned()));
    };
    let Some(pr) = state.prs.iter_mut().find(|pr| matches_key(pr, key)) else {
        eprintln!("no pull requests found for {key}");
        return Ok(1);
    };
    change(pr);
    save(state_path, state)?;
    Ok(0)
}

fn view(args: &[String], state_path: &Path, state: &mut FixtureState) -> FakeResult<i32> {
    let Some(key) = args.get(2) else {
        return Err(FakeError::Usage("pr view missing target".to_owned()));
    };
    let Some(index) = state.prs.iter().position(|pr| matches_key(pr, key)) else {
        eprintln!("no pull requests found for {key}");
        return Ok(1);
    };
    if let Some(left) = state.views_left {
        let Some(left) = left.checked_sub(1) else {
            eprintln!("error connecting to api.github.com");
            return Ok(1);
        };
        state.views_left = Some(left);
        save(state_path, state)?;
    }
    let mut shown = state.prs[index].clone();
    if state.undecided_views > 0 {
        state.undecided_views -= 1;
        save(state_path, state)?;
        shown["mergeStateStatus"] = Value::from("UNKNOWN");
    }
    println!("{}", serde_json::to_string(&shown)?);
    if state.prs[index].get("landing").and_then(Value::as_bool) == Some(true) {
        state.prs[index]["state"] = Value::from("MERGED");
        state.prs[index]["landing"] = Value::from(false);
        save(state_path, state)?;
    }
    Ok(0)
}

fn merge(args: &[String], state_path: &Path, state: &mut FixtureState) -> FakeResult<i32> {
    let Some(key) = args.get(2) else {
        return Err(FakeError::Usage("pr merge missing target".to_owned()));
    };
    let Some(expected) = value_after(args, "--match-head-commit") else {
        return Err(FakeError::Usage(
            "pr merge missing --match-head-commit".to_owned(),
        ));
    };
    let Some(index) = state.prs.iter().position(|pr| matches_key(pr, key)) else {
        eprintln!("no pull requests found for {key}");
        return Ok(1);
    };
    if state.merge_mode == MergeMode::MergedElsewhereFirst {
        state.prs[index]["state"] = Value::from("MERGED");
        state.prs[index]["headRefOid"] = Value::from("e".repeat(40));
        save(state_path, state)?;
    }
    let head = state.prs[index]
        .get("headRefOid")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if head != expected {
        eprintln!(
            "GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)"
        );
        return Ok(1);
    }
    if state.prs[index].get("state").and_then(Value::as_str) != Some("OPEN") {
        eprintln!("GraphQL: Pull Request is not mergeable (mergePullRequest)");
        return Ok(1);
    }
    let number = state.prs[index]["number"].as_u64().unwrap_or_default();
    let moved = state.moved_under_merges.contains(&number);
    if moved {
        state.moved_under_merges.retain(|other| *other != number);
        let base = state.prs[index]["baseRefName"].as_str().unwrap_or_default();
        foreign_change_on_remote(state, &format!("refs/heads/{base}"))?;
    }
    if moved || state.base_moving_answers > 0 {
        if !moved {
            state.base_moving_answers -= 1;
        }
        save(state_path, state)?;
        eprintln!(
            "GraphQL: Base branch was modified. Review and try the merge again. (mergePullRequest)"
        );
        return Ok(1);
    }
    if state.refused_merges.contains(&number) {
        eprintln!("GraphQL: Pull Request is not mergeable (mergePullRequest)");
        return Ok(1);
    }
    let mode = state.merge_mode;
    let merges = matches!(
        mode,
        MergeMode::Merges | MergeMode::MergesButAnswerIsLost | MergeMode::MergesThenHangs
    );
    if merges && state.squashes_on_remote && !squash_on_remote(state, index)? {
        eprintln!("GraphQL: Pull Request is not mergeable (mergePullRequest)");
        return Ok(1);
    }
    match mode {
        MergeMode::Merges | MergeMode::MergesButAnswerIsLost | MergeMode::MergesThenHangs => {
            state.prs[index]["state"] = Value::from("MERGED");
        }
        MergeMode::MergesLate => state.prs[index]["landing"] = Value::from(true),
        MergeMode::AcceptsAndMoves => {
            state.prs[index]["headRefOid"] = Value::from("e".repeat(40));
            state.prs[index]["pinnedHead"] = Value::from(true);
        }
        MergeMode::AnswerIsLost
        | MergeMode::AcceptsWithoutMerging
        | MergeMode::HangsWithoutMerging
        | MergeMode::MergedElsewhereFirst => {}
    }
    save(state_path, state)?;
    match mode {
        MergeMode::MergesButAnswerIsLost | MergeMode::AnswerIsLost | MergeMode::MergesLate => {
            return Ok(lost_answer());
        }
        MergeMode::MergesThenHangs | MergeMode::HangsWithoutMerging => {
            std::thread::sleep(std::time::Duration::from_secs(state.hang_seconds))
        }
        MergeMode::Merges
        | MergeMode::AcceptsWithoutMerging
        | MergeMode::AcceptsAndMoves
        | MergeMode::MergedElsewhereFirst => {}
    }
    println!("Merged {key}");
    Ok(0)
}

fn squash_on_remote(state: &mut FixtureState, index: usize) -> FakeResult<bool> {
    let pr = &state.prs[index];
    let text = |name: &str| pr[name].as_str().unwrap_or_default().to_owned();
    let (base, head, title) = (text("baseRefName"), text("headRefOid"), text("title"));
    let target = format!("refs/heads/{base}");
    let Ok(tree) = remote_git(state, &["merge-tree", "--write-tree", &target, &head]) else {
        return Ok(false);
    };
    commit_on_remote(state, &target, &tree, &title)?;
    if state.foreign_change_after_merge {
        state.foreign_change_after_merge = false;
        foreign_change_on_remote(state, &target)?;
    }
    state.undecided_views = state.undecided_views_after_merge;
    Ok(true)
}

fn foreign_change_on_remote(state: &FixtureState, target: &str) -> FakeResult<()> {
    let old = remote_git(state, &["ls-tree", target])?;
    let known = old.lines().next().and_then(|line| line.split_once('\t'));
    let (entry, _) =
        known.ok_or_else(|| FakeError::Usage("the target branch is empty".to_owned()))?;
    let tree = remote_git_with(
        state,
        &["mktree"],
        &format!("{old}\n{entry}\tforeign.txt\n"),
    )?;
    commit_on_remote(state, target, &tree, "foreign work")
}

fn commit_on_remote(
    state: &FixtureState,
    target: &str,
    tree: &str,
    message: &str,
) -> FakeResult<()> {
    let commit = remote_git(
        state,
        &[
            "-c",
            "user.name=GitHub",
            "-c",
            "user.email=github@example.invalid",
            "commit-tree",
            "-p",
            target,
            "-m",
            message,
            tree,
        ],
    )?;
    remote_git(state, &["update-ref", target, &commit])?;
    Ok(())
}

fn remote_git(state: &FixtureState, args: &[&str]) -> FakeResult<String> {
    remote_git_with(state, args, "")
}

fn remote_git_with(state: &FixtureState, args: &[&str], input: &str) -> FakeResult<String> {
    let remote = state
        .remote
        .as_ref()
        .ok_or_else(|| FakeError::Usage("squashing needs a remote".to_owned()))?;
    let mut child = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(remote)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(FakeError::Usage(format!("git {} failed", args.join(" "))));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn lost_answer() -> i32 {
    eprintln!("Post \"https://api.github.com/graphql\": unexpected EOF");
    1
}

fn branch_head(state: &FixtureState, branch: &str) -> FakeResult<Option<String>> {
    let Some(remote) = &state.remote else {
        return Ok(None);
    };
    let output = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(remote)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .output()?;
    let head = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((!head.is_empty()).then_some(head))
}

fn follow_remote(state: &mut FixtureState) -> FakeResult<()> {
    for index in 0..state.prs.len() {
        let pr = &state.prs[index];
        let open = pr.get("state").and_then(Value::as_str) == Some("OPEN");
        let fork = pr.get("isCrossRepository").and_then(Value::as_bool) == Some(true);
        let pinned = pr.get("pinnedHead").and_then(Value::as_bool) == Some(true);
        let Some(branch) = pr.get("headRefName").and_then(Value::as_str) else {
            continue;
        };
        if open
            && !fork
            && !pinned
            && let Some(head) = branch_head(state, branch)?
        {
            state.prs[index]["headRefOid"] = Value::from(head);
        }
    }
    Ok(())
}

fn merge_snapshot(args: &[String], state: &FixtureState) -> FakeResult<i32> {
    let Some(key) = args
        .windows(2)
        .filter(|pair| pair[0] == "-f")
        .find_map(|pair| pair[1].strip_prefix("url="))
    else {
        return Err(FakeError::Usage("api graphql missing url".to_owned()));
    };
    let host = key
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next());
    if value_after(args, "--hostname") != host {
        eprintln!("HTTP 404: graphql sent to the wrong host for {key}");
        return Ok(1);
    }
    let resource = find_pr(state, key).map(|pr| {
        let rule = |name: &str, default: Value| {
            pr.get(name)
                .or_else(|| state.rules.get(name))
                .cloned()
                .unwrap_or(default)
        };
        json!({
            "isInMergeQueue": rule("isInMergeQueue", Value::from(false)),
            "isMergeQueueEnabled": rule("isMergeQueueEnabled", Value::from(false)),
            "autoMergeRequest": rule("autoMergeRequest", Value::Null),
            "reviewDecision": rule("reviewDecision", Value::Null),
            "baseRef": rule("baseRef", json!({
                "branchProtectionRule": null,
                "refUpdateRule": null,
                "rules": { "nodes": [] },
            })),
            "baseRepository": {
                "viewerPermission": rule("viewerPermission", Value::from("WRITE")),
                "squashMergeAllowed": rule("squashMergeAllowed", Value::from(true)),
            },
        })
    });
    println!("{}", json!({ "data": { "resource": resource } }));
    Ok(0)
}

fn gists(
    path: &str,
    args: &[String],
    state_path: &Path,
    state: &mut FixtureState,
) -> FakeResult<i32> {
    if value_after(args, "--hostname") != Some("github.com") {
        return Err(FakeError::Usage("gists need github.com".to_owned()));
    }
    let method = value_after(args, "--method").unwrap_or("GET");
    let Some(id) = path.strip_prefix("gists/") else {
        return match method {
            "POST" => create_gist(state_path, state),
            _ if state.gist_mode == GistMode::AnswersAreLost => Ok(lost_answer()),
            _ => {
                let per_page = query_number(path, "per_page").unwrap_or(30).clamp(1, 100);
                let page = query_number(path, "page").unwrap_or(1).max(1);
                let own = state
                    .gists
                    .iter()
                    .filter(|gist| gist["owner"]["login"] == state.account.as_str())
                    .skip(per_page * (page - 1))
                    .take(per_page)
                    .collect::<Vec<_>>();
                println!("{}", serde_json::to_string(&own)?);
                Ok(0)
            }
        };
    };
    let Some(index) = state.gists.iter().position(|gist| gist["id"] == id) else {
        eprintln!("gh: Not Found (HTTP 404)");
        return Ok(1);
    };
    if method != "DELETE" {
        println!("{}", state.gists[index]);
        return Ok(0);
    }
    let own = state.gists[index]["owner"]["login"] == state.account.as_str();
    if !own || state.gist_mode == GistMode::DeleteIsHidden {
        eprintln!("gh: Not Found (HTTP 404)");
        return Ok(1);
    }
    state.gists.remove(index);
    save(state_path, state)?;
    Ok(0)
}

fn query_number(path: &str, name: &str) -> Option<usize> {
    let (_, query) = path.split_once('?')?;
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value.parse().ok())
}

fn create_gist(state_path: &Path, state: &mut FixtureState) -> FakeResult<i32> {
    let mut gist: Value = serde_json::from_reader(std::io::stdin())?;
    while state.gist_mode == GistMode::CreatesWhenReleased {
        std::thread::sleep(std::time::Duration::from_millis(10));
        if let Ok(next) = serde_json::from_str(&std::fs::read_to_string(state_path)?) {
            *state = next;
        }
    }
    if matches!(
        state.gist_mode,
        GistMode::AnswerIsLost | GistMode::AnswersAreLost
    ) {
        return Ok(lost_answer());
    }
    if state.gist_mode == GistMode::CreatesSlowly {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    let id = format!("{:032x}", state.gists.len() + 1);
    gist["html_url"] = Value::from(format!("https://gist.github.com/{}/{id}", state.account));
    gist["id"] = Value::from(id);
    gist["owner"] = json!({ "login": state.account });
    state.gists.push(gist.clone());
    save(state_path, state)?;
    if state.gist_mode == GistMode::CreatesButAnswerIsLost {
        return Ok(lost_answer());
    }
    if state.gist_mode == GistMode::AnswerHasNoAddress {
        gist["html_url"] = Value::from("");
    }
    println!("{gist}");
    Ok(0)
}

fn find_pr<'a>(state: &'a FixtureState, key: &str) -> Option<&'a Value> {
    state.prs.iter().find(|pr| matches_key(pr, key))
}

fn matches_key(pr: &Value, key: &str) -> bool {
    pr.get("url").and_then(Value::as_str) == Some(key)
        || pr.get("headRefName").and_then(Value::as_str) == Some(key)
        || pr
            .get("number")
            .and_then(Value::as_u64)
            .is_some_and(|number| number.to_string() == key)
}

fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

fn save(path: &Path, state: &FixtureState) -> FakeResult<()> {
    let next = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&next, serde_json::to_string_pretty(state)?)?;
    std::fs::rename(next, path)?;
    Ok(())
}

fn append_log(path: &Path, entry: &Value) -> FakeResult<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{entry}")?;
    file.flush()?;
    Ok(())
}

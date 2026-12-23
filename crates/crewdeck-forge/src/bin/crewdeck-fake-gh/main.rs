use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
    fail_create: Option<String>,
    #[serde(default)]
    fail_merge: Option<String>,
    #[serde(default)]
    queue_on_merge: bool,
    #[serde(default)]
    land_queued_merge_after_view: bool,
    #[serde(default)]
    auth_error: Option<String>,
}

fn default_next_number() -> u64 {
    1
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
    match args
        .first()
        .map(String::as_str)
        .zip(args.get(1).map(String::as_str))
    {
        Some(("pr", "list")) => list(&args, &state),
        Some(("pr", "create")) => create(&args, &invocation.state_path, &mut state),
        Some(("pr", "view")) => view(&args, &invocation.state_path, &mut state),
        Some(("pr", "merge")) => merge(&args, &invocation.state_path, &mut state),
        Some(("api", "graphql")) => merge_snapshot(&args, &state),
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
    if let Some(error) = &state.fail_create {
        eprintln!("{error}");
        return Ok(1);
    }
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
    let number = state.next_number;
    state.next_number += 1;
    let url = format!("https://github.example.test/acme/demo/pull/{number}");
    let checks = state.check_template.clone().unwrap_or_else(|| {
        vec![json!({
            "__typename": "CheckRun",
            "name": "test",
            "status": "COMPLETED",
            "conclusion": "SUCCESS",
            "detailsUrl": "https://github.example.test/checks/test"
        })]
    });
    let pr = json!({
        "number": number,
        "url": url,
        "title": title,
        "state": "OPEN",
        "isDraft": state.is_draft,
        "mergeable": state.mergeable,
        "mergeStateStatus": state.merge_state_status,
        "headRefName": branch,
        "headRefOid": state.head,
        "baseRefName": base,
        "isCrossRepository": false,
        "statusCheckRollup": checks,
    });
    state.prs.push(pr.clone());
    save(state_path, state)?;
    println!("{}", pr["url"].as_str().unwrap_or_default());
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
    println!("{}", serde_json::to_string(&state.prs[index])?);
    if state.land_queued_merge_after_view
        && state.prs[index]
            .get("isInMergeQueue")
            .and_then(Value::as_bool)
            == Some(true)
    {
        state.prs[index]["state"] = Value::from("MERGED");
        state.prs[index]["isInMergeQueue"] = Value::from(false);
        save(state_path, state)?;
    }
    Ok(0)
}

fn merge(args: &[String], state_path: &Path, state: &mut FixtureState) -> FakeResult<i32> {
    if let Some(error) = &state.fail_merge {
        eprintln!("{error}");
        return Ok(1);
    }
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
    let head = state.prs[index]
        .get("headRefOid")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if head != expected {
        eprintln!("pull request head {head} does not match expected commit {expected}");
        return Ok(1);
    }
    if state.prs[index].get("state").and_then(Value::as_str) != Some("OPEN") {
        eprintln!("pull request {key} is not open");
        return Ok(1);
    }
    if state.queue_on_merge {
        state.prs[index]["isInMergeQueue"] = Value::from(true);
        save(state_path, state)?;
        println!("Queued {key}");
    } else {
        state.prs[index]["state"] = Value::from("MERGED");
        save(state_path, state)?;
        println!("Merged {key}");
    }
    Ok(0)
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
        json!({
            "state": pr.get("state").cloned().unwrap_or(Value::Null),
            "headRefOid": pr.get("headRefOid").cloned().unwrap_or(Value::Null),
            "isInMergeQueue": pr.get("isInMergeQueue").and_then(Value::as_bool).unwrap_or(false),
            "autoMergeRequest": pr.get("autoMergeRequest").cloned().unwrap_or(Value::Null),
        })
    });
    println!("{}", json!({ "data": { "resource": resource } }));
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
    std::fs::write(path, serde_json::to_string_pretty(state)?)?;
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

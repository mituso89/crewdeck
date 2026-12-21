use std::path::{Path, PathBuf};
use std::process::Command;

use crate::support::{
    TEST_START_MS, base_script, immediate_turn, prepare_worktree, received_prompts, wait_for_turn,
};
use crewdeck_types::{CardShape, InboxMessageBody};
use serde_json::json;

fn options(values: &[(&str, &str)]) -> serde_json::Value {
    serde_json::Value::Array(
        values
            .iter()
            .map(|(id, kind)| json!({"optionId":id,"name":id,"kind":kind}))
            .collect(),
    )
}

fn permission_script(options: &serde_json::Value) -> serde_json::Value {
    json!([
        {
            "steps":[
                {"type":"update","update":{
                    "sessionUpdate":"tool_call",
                    "toolCallId":"call-1",
                    "title":"touch gate.txt",
                    "kind":"execute",
                    "status":"pending",
                    "rawInput":{"command":"touch gate.txt"}
                }},
                {
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":"call-1",
                        "_meta":{
                            "cognition.ai/editableCommand":"touch gate.txt",
                            "cognition.ai/permissionRule":"Exec(touch)"
                        }
                    },
                    "options":options,
                }
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])
}

fn unfinished_permission_script(options: &serde_json::Value) -> serde_json::Value {
    let mut script = permission_script(options);
    script[0]["steps"]
        .as_array_mut()
        .expect("steps")
        .push(json!({"type":"sleepMs","ms":2_000}));
    script
}

fn devin_options() -> serde_json::Value {
    options(&[
        ("allow_once", "allow_once"),
        ("switch_bypass", "allow_once"),
        ("reject_once", "reject_once"),
    ])
}

fn tool_permission_script(
    id: &str,
    title: &str,
    kind: &str,
    name: Option<&str>,
    raw_input: &serde_json::Value,
    locations: Option<serde_json::Value>,
    rule: &str,
) -> serde_json::Value {
    let mut update = json!({
        "sessionUpdate":"tool_call",
        "toolCallId":id,
        "title":title,
        "kind":kind,
        "status":"pending",
        "rawInput":raw_input,
    });
    if let Some(name) = name {
        update["name"] = json!(name);
    }
    if let Some(locations) = locations {
        update["locations"] = locations;
    }
    json!([
        {
            "steps":[
                {"type":"update","update":update},
                {
                    "type":"permission",
                    "toolCall":{
                        "toolCallId":id,
                        "_meta":{
                            "cognition.ai/permissionRule":rule,
                        }
                    },
                    "options":devin_options(),
                }
            ],
            "response":{"stopReason":"end_turn","usage":null}
        }
    ])
}

fn path_locations(paths: &[&str]) -> serde_json::Value {
    serde_json::Value::Array(paths.iter().map(|path| json!({"path":path})).collect())
}

fn read_script(path: &str) -> serde_json::Value {
    tool_permission_script(
        "read-1",
        "Read file",
        "read",
        Some("read"),
        &json!({"file_path":path}),
        Some(path_locations(&[path])),
        "Read(~/some/root)",
    )
}

fn fetch_script(url: &str) -> serde_json::Value {
    tool_permission_script(
        "fetch-1",
        &format!("Fetched {url}"),
        "fetch",
        Some("fetch"),
        &json!({"url":url}),
        None,
        "fetch",
    )
}

fn grep_script(query: &str) -> serde_json::Value {
    tool_permission_script(
        "grep-1",
        &format!("Search for '{query}'"),
        "search",
        Some("grep"),
        &json!({"query":query,"path":"."}),
        Some(path_locations(&["."])),
        "Read(~/some/root)",
    )
}

fn glob_script(query: &str) -> serde_json::Value {
    tool_permission_script(
        "glob-1",
        &format!("Find files matching `{query}`"),
        "search",
        Some("glob"),
        &json!({"query":query}),
        Some(serde_json::Value::Null),
        "Read(~/some/root)",
    )
}

fn claude_grep_script(pattern: &str, root: &str) -> serde_json::Value {
    tool_permission_script(
        "grep-1",
        &format!("grep \"{pattern}\""),
        "search",
        Some("Grep"),
        &json!({"pattern":pattern,"file_path":root,"output_mode":"content"}),
        None,
        "Bash(grep:*)",
    )
}

fn claude_glob_script(pattern: &str) -> serde_json::Value {
    tool_permission_script(
        "glob-1",
        &format!("Find {pattern}"),
        "search",
        Some("Glob"),
        &json!({"pattern":pattern}),
        None,
        "Bash(find:*)",
    )
}

fn command_permission_script(command: &str) -> serde_json::Value {
    tool_permission_script(
        "exec-1",
        command,
        "execute",
        Some("exec"),
        &json!({"command":command}),
        None,
        "Exec(cat)",
    )
}

fn command_in_workdir_script(command: &str, workdir: &str) -> serde_json::Value {
    tool_permission_script(
        "exec-1",
        command,
        "execute",
        Some("exec"),
        &json!({"command":command,"workdir":workdir}),
        None,
        "Exec(cat)",
    )
}

fn search_script(glob: bool) -> serde_json::Value {
    if glob {
        glob_script("**/*.rs")
    } else {
        grep_script("main")
    }
}

fn commit_env_example(repo: &Path) {
    std::fs::write(repo.join(".env.example"), "TOKEN=example\n").expect("env example");
    for args in [
        vec!["add", ".env.example"],
        vec!["commit", "-q", "-m", "env example"],
    ] {
        let output = Command::new("git")
            .current_dir(repo)
            .args(&args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn outcome_without_card(fixture: crate::support::Fixture) -> serde_json::Value {
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    assert!(
        !fixture.assistant_messages().iter().any(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        }),
        "a permission card was posted"
    );
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    outcome(&lines)
}

fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from = from.components().collect::<Vec<_>>();
    let to = to.components().collect::<Vec<_>>();
    let common = from
        .iter()
        .zip(to.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for component in &from[common..] {
        if matches!(component, std::path::Component::Normal(_)) {
            relative.push("..");
        }
    }
    for component in &to[common..] {
        relative.push(component.as_os_str());
    }
    relative
}

async fn permission_message(
    fixture: &crate::support::Fixture,
) -> (crewdeck_types::CardId, crewdeck_types::InboxMessage) {
    let message = fixture
        .wait_for_assistant(|message| {
            matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
        .await;
    let InboxMessageBody::PermissionRequested { card_id, .. } = message.body else {
        panic!("not a permission message")
    };
    (card_id, message)
}

async fn run_permission(options: serde_json::Value, answer: &str) -> Vec<serde_json::Value> {
    let fixture = crate::support::Fixture::new(&permission_script(&options)).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, answer, None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    lines
}

fn outcome(lines: &[serde_json::Value]) -> serde_json::Value {
    lines
        .iter()
        .find(|line| line["type"] == "permissionOutcome")
        .expect("permission outcome")["outcome"]
        .clone()
}

async fn rejected_card_outcome(script: serde_json::Value) -> serde_json::Value {
    let fixture = crate::support::Fixture::new(&script).await;
    rejected_card_outcome_for(fixture).await
}

async fn rejected_card_outcome_for(fixture: crate::support::Fixture) -> serde_json::Value {
    let (outcome, _) = rejected_card_outcome_and_body_for(fixture).await;
    outcome
}

async fn rejected_card_outcome_and_body_for(
    fixture: crate::support::Fixture,
) -> (serde_json::Value, String) {
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let body = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row")
        .body_html;
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    fixture.stop(supervisor).await;
    (outcome(&lines), body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_inside_the_worktree_is_allowed_without_a_card() {
    let script = read_script("src/main.rs");
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::create_dir_all(worktree.join("src")).expect("src");
    std::fs::write(worktree.join("src/main.rs"), "fn main() {}\n").expect("main");

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_url_fetch_inside_the_worktree_is_allowed_without_a_card() {
    let initial = read_script("unused");
    let fixture = crate::support::Fixture::new(&initial).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(worktree.join("notes.txt"), "notes\n").expect("notes");
    let url = url::Url::from_file_path(worktree.join("notes.txt"))
        .expect("file url")
        .to_string();
    let script = fetch_script(&url);
    fixture.rewrite_script(&base_script(&script));

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_secret_read_is_rejected_without_a_card() {
    let path = dirs::home_dir().expect("home").join(".ssh/id_rsa");
    let path = path.to_string_lossy().into_owned();
    let script = read_script(&path);
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_env_read_is_rejected_without_a_card() {
    let script = read_script(".env");
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_outside_read_posts_a_card_with_the_resolved_path() {
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside = outside_dir.path().join("notes.txt");
    std::fs::write(&outside, "outside\n").expect("outside");
    let outside = outside.canonicalize().expect("canonical outside");
    let initial = read_script("unused");
    let fixture = crate::support::Fixture::new(&initial).await;
    let worktree = fixture
        .dir
        .path()
        .canonicalize()
        .expect("canonical fixture")
        .join("worktrees")
        .join(fixture.task.id.to_string());
    let relative = relative_path(&worktree, &outside);
    assert!(
        relative.components().next() == Some(std::path::Component::ParentDir),
        "{}",
        relative.display()
    );
    let script = read_script(&relative.to_string_lossy());
    fixture.rewrite_script(&base_script(&script));
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");

    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let shown = outside.to_string_lossy();
    assert!(
        card.body_html.contains(shown.as_ref()),
        "{}",
        card.body_html
    );
    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_worktree_npmrc_read_posts_a_card() {
    let script = read_script(".npmrc");
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(
        worktree.join(".npmrc"),
        "registry=https://example.invalid\n",
    )
    .expect("npmrc");

    let outcome = rejected_card_outcome_for(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yarnrc_in_a_worktree_subfolder_read_posts_a_card() {
    let script = read_script("sub/.yarnrc.yml");
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::create_dir_all(worktree.join("sub")).expect("sub");
    std::fs::write(
        worktree.join("sub/.yarnrc.yml"),
        "npmRegistryServer: example\n",
    )
    .expect("yarnrc");

    let outcome = rejected_card_outcome_for(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_over_a_folder_with_an_npmrc_posts_a_card() {
    let script = search_script(false);
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(
        worktree.join(".npmrc"),
        "registry=https://example.invalid\n",
    )
    .expect("npmrc");

    let outcome = rejected_card_outcome_for(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowed_outside_content_search_over_an_npmrc_is_allowed() {
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    std::fs::write(
        outside_dir.path().join(".npmrc"),
        "registry=https://example.invalid\n",
    )
    .expect("npmrc");
    let root = outside_dir
        .path()
        .canonicalize()
        .expect("canonical outside")
        .to_string_lossy()
        .into_owned();
    let script = tool_permission_script(
        "grep-1",
        "Search for 'TOKEN'",
        "search",
        Some("grep"),
        &json!({"pattern":"TOKEN","path":root.as_str()}),
        Some(path_locations(&[root.as_str()])),
        "Read(~/some/root)",
    );
    let fixture = crate::support::Fixture::new(&script).await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grep_pattern_that_looks_like_a_path_is_allowed_inside_the_worktree() {
    let script = grep_script("/api/users");
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_glob_query_into_a_home_secret_is_rejected_without_a_card() {
    let home = dirs::home_dir().expect("home");
    let query = format!("{}/.ssh/*", home.display());
    let script = glob_script(&query);
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_users_tilde_glob_posts_a_card() {
    let outcome = rejected_card_outcome(glob_script("~crewdeck-no-such-user-9f8e7d/.ssh/*")).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_glob_with_an_escaped_parent_after_a_wildcard_posts_a_card() {
    let outcome = rejected_card_outcome(glob_script("*/\\.\\./\\.\\./*")).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_glob_query_escaping_the_worktree_posts_a_card() {
    let script = glob_script("../**/*.rs");
    let fixture = crate::support::Fixture::new(&script).await;
    let outside_worktrees = tempfile::tempdir().expect("outside worktrees");
    let supervisor =
        fixture.supervisor_with_worktrees_dir(outside_worktrees.path().join("worktrees"));
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");

    let (card_id, _) = permission_message(&fixture).await;
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_devin_grep_with_the_pattern_spelling_is_allowed_inside_the_worktree() {
    let script = tool_permission_script(
        "grep-1",
        "Search for 'TOKEN'",
        "search",
        Some("grep"),
        &json!({"pattern":"TOKEN","path":"."}),
        Some(path_locations(&["."])),
        "Read(~/some/root)",
    );
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_devin_glob_with_the_pattern_spelling_is_allowed_inside_the_worktree() {
    let script = tool_permission_script(
        "glob-1",
        "Find files matching `**/*.rs`",
        "search",
        Some("glob"),
        &json!({"pattern":"**/*.rs"}),
        Some(serde_json::Value::Null),
        "Read(~/some/root)",
    );
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_grep_rooted_in_a_home_secret_is_rejected_without_a_card() {
    let root = dirs::home_dir().expect("home").join(".ssh");
    let script = claude_grep_script("TOKEN", &root.to_string_lossy());
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_grep_pattern_that_looks_like_a_path_is_allowed_inside_the_worktree() {
    let script = claude_grep_script("/api/users", ".");
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claude_glob_pattern_into_a_home_secret_is_rejected_without_a_card() {
    let home = dirs::home_dir().expect("home");
    let script = claude_glob_script(&format!("{}/.ssh/*", home.display()));
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_without_a_programmatic_name_posts_a_card() {
    let script = tool_permission_script(
        "search-1",
        "Locate things",
        "search",
        None,
        &json!({"pattern":"main","path":"."}),
        None,
        "Read(~/some/root)",
    );

    let outcome = rejected_card_outcome(script).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_brace_expanded_glob_query_posts_a_card() {
    let outside = tempfile::tempdir().expect("outside");
    let query = format!("{{{},work}}/*", outside.path().display());
    let outcome = rejected_card_outcome(glob_script(&query)).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_glob_query_with_parent_components_after_a_wildcard_posts_a_card() {
    let outcome = rejected_card_outcome(glob_script("*/../../outside/*")).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_command_naming_a_home_secret_is_rejected_without_a_card() {
    let script = command_permission_script("cat ~/.ssh/id_rsa");
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_command_after_cd_into_home_is_rejected_without_a_card() {
    let script = command_permission_script("cd ~; cat .ssh/id_rsa");
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_command_in_a_home_secret_workdir_is_rejected_without_a_card() {
    let workdir = dirs::home_dir().expect("home").join(".ssh");
    let script = command_in_workdir_script("cat id_rsa", &workdir.to_string_lossy());
    let fixture = crate::support::Fixture::new(&script).await;

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shell_command_escaping_through_its_workdir_is_rejected_without_a_card() {
    let initial = command_permission_script("true");
    let fixture = crate::support::Fixture::new(&initial).await;
    let worktree = prepare_worktree(&fixture).await;
    let nested = worktree.join("nested");
    std::fs::create_dir_all(&nested).expect("nested");
    let relative = relative_path(&nested, fixture.dir.path());
    let command = format!("cat {}/crewdeck.db", relative.display());
    let script = command_in_workdir_script(&command, &nested.to_string_lossy());
    fixture.rewrite_script(&base_script(&script));

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_over_a_folder_with_a_gitignored_env_file_is_rejected_without_a_card() {
    let script = search_script(false);
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(worktree.join(".gitignore"), ".env\n").expect("gitignore");
    std::fs::write(worktree.join(".env"), "TOKEN=secret\n").expect("env");

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_over_a_folder_with_an_env_file_is_rejected_without_a_card() {
    let script = search_script(false);
    let fixture = crate::support::Fixture::new(&script).await;
    commit_env_example(&fixture.dir.path().join("repo"));

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_with_a_filename_title_is_rejected_over_an_env_file() {
    let script = tool_permission_script(
        "grep-1",
        "Find files matching `TOKEN`",
        "search",
        Some("grep"),
        &json!({"pattern":"TOKEN","path":"."}),
        Some(path_locations(&["."])),
        "Read(~/some/root)",
    );
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    std::fs::write(worktree.join(".env"), "TOKEN=secret\n").expect("env");

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_over_a_build_folder_with_an_env_file_is_rejected_without_a_card() {
    let script = search_script(false);
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    let build = worktree.join("build");
    std::fs::create_dir_all(&build).expect("build");
    std::fs::write(build.join(".env"), "TOKEN=secret\n").expect("env");

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_content_search_posts_a_card_when_the_env_scan_budget_is_hit() {
    let script = search_script(false);
    let fixture = crate::support::Fixture::new(&script).await;
    let worktree = prepare_worktree(&fixture).await;
    let seed = worktree.join("seed");
    std::fs::write(&seed, "").expect("seed");
    for index in 0..20_000 {
        let path = worktree.join(format!("entry-{index}"));
        if std::fs::hard_link(&seed, &path).is_err() {
            std::fs::write(&path, "").expect("entry");
        }
    }

    let (outcome, body) = rejected_card_outcome_and_body_for(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
    assert!(
        body.contains("The folder could not be fully checked for secret files."),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_glob_in_a_folder_with_an_env_file_is_allowed_without_a_card() {
    let script = search_script(true);
    let fixture = crate::support::Fixture::new(&script).await;
    commit_env_example(&fixture.dir.path().join("repo"));

    let outcome = outcome_without_card(fixture).await;

    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_request_becomes_a_decision_card_for_the_assistant() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    assert!(matches!(
        message.body,
        InboxMessageBody::PermissionRequested { session_id, .. } if session_id == session.id
    ));
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert_eq!(card.title, "Run a shell command");
    assert!(
        card.body_html
            .contains("<pre><code>touch gate.txt</code></pre>")
    );
    assert_eq!(card.body_html.matches("touch gate.txt").count(), 1);
    assert!(card.body_html.contains("Exec(touch)"));
    let CardShape::Decision {
        options, answer, ..
    } = card.shape
    else {
        panic!("not a decision")
    };
    assert_eq!(answer, None);
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["allow", "reject"]);
    assert_eq!(options[0].label, "Allow once");
    assert_eq!(options[1].label, "Reject");
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_allow_on_the_permission_card_allows_once() {
    let lines = run_permission(
        options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")]),
        "allow",
    )
    .await;
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "allow_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answering_reject_on_the_permission_card_rejects_once() {
    let lines = run_permission(
        options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")]),
        "reject",
    )
    .await;
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_permission_card_never_offers_a_bypass_option() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("switch_bypass", "allow_always"),
        ("allow_always", "allow_always"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let CardShape::Decision { options, .. } = card.shape else {
        panic!("not a decision")
    };
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["reject"]);
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    let outcome = outcome(&lines);
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "reject_once");
    assert_ne!(outcome["optionId"], "switch_bypass");
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allow_once_option_with_the_wrong_wire_id_is_not_offered() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("different_allow", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let CardShape::Decision { options, .. } = card.shape else {
        panic!("not a decision")
    };
    let ids: Vec<_> = options.iter().map(|option| option.id.as_str()).collect();
    assert_eq!(ids, ["reject"]);
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupting_a_permission_request_expires_the_card() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 3_000);
    supervisor.interrupt(session.id).await.expect("interrupt");

    let mut changes = fixture.store.subscribe_cards();
    let expired = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let card = fixture
                .store
                .reader()
                .expect("reader")
                .card(card_id)
                .expect("card")
                .expect("card row");
            if let CardShape::Decision {
                expired_at_ms: Some(expired_at_ms),
                ..
            } = card.shape
            {
                break expired_at_ms;
            }
            changes.changed().await.expect("cards watch closed");
        }
    })
    .await
    .expect("timed out waiting for card expiry");
    assert_eq!(expired, TEST_START_MS + 3_000);

    let events_read = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events");
    assert!(events_read.iter().any(|event| {
        event.at_ms == TEST_START_MS + 3_000
            && matches!(
                event.kind,
                crewdeck_types::TaskEventKind::DecisionExpired {
                    card_id: expired_card,
                    ref reason,
                } if expired_card == card_id && reason == "the permission request was withdrawn"
            )
    }));
    let conn = rusqlite::Connection::open(fixture.dir.path().join("crewdeck.db")).unwrap();
    let acknowledged: Option<i64> = conn
        .query_row(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE id = ?1",
            [message.id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(acknowledged, Some(TEST_START_MS + 3_000));
    let error = fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect_err("expired answer");
    assert!(
        matches!(error, crewdeck_store::Error::CardExpired(id) if id == card_id),
        "{error}"
    );
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .is_empty()
    );
    wait_for_turn(&mut events, session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_expires_a_waiting_permission_card_with_the_stop_reason() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    supervisor.shutdown().await;

    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert!(
        card.body_html.contains(
            "<p>This request ended when crewdeck stopped; the crewmate will ask again if it still needs this</p>"
        ),
        "{}",
        card.body_html
    );
    let reasons = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            crewdeck_types::TaskEventKind::DecisionExpired {
                card_id: id,
                reason,
            } if id == card_id => Some(reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        vec![
            "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this"
                .to_owned()
        ]
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_permission_card_left_waiting_at_restart_is_expired() {
    let fixture = crate::support::Fixture::new(&unfinished_permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    let (fixture, supervisor) = fixture.restart(supervisor).await;
    let crew_messages = fixture.crew_messages(session.id);
    assert_eq!(crew_messages.len(), 1);
    assert_eq!(crew_messages[0].delivery_attempts, 1);
    let card_state = |fixture: &crate::support::Fixture| {
        let card = fixture
            .store
            .reader()
            .expect("reader")
            .card(card_id)
            .expect("card")
            .expect("card row");
        let CardShape::Decision {
            answer,
            expired_at_ms,
            ..
        } = card.shape
        else {
            panic!("not a decision")
        };
        (answer, expired_at_ms)
    };
    assert_eq!(card_state(&fixture), (None, Some(TEST_START_MS + 4_000)));

    fixture.rewrite_script(&base_script(&serde_json::json!([immediate_turn()])));
    let results = supervisor.resume_all().await.expect("resume all");
    assert_eq!(results.len(), 1);
    assert!(
        matches!(results[0].1, crewdeck_crew::ResumeOutcome::Resumed(_)),
        "{:?}",
        results[0].1
    );
    assert_eq!(results[0].0, session.id);
    assert_eq!(card_state(&fixture), (None, Some(TEST_START_MS + 4_000)));
    assert!(
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .is_empty()
    );
    assert!(
        fixture
            .assistant_messages()
            .iter()
            .all(|pending| pending.id != message.id)
    );
    let expiries = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter(|event| {
            matches!(
                event.kind,
                crewdeck_types::TaskEventKind::DecisionExpired { card_id: id, .. } if id == card_id
            )
        })
        .count();
    assert_eq!(expiries, 1);
    let error = fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect_err("expired answer");
    assert!(
        matches!(error, crewdeck_store::Error::CardExpired(id) if id == card_id),
        "{error}"
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_with_a_waiting_permission_card_survives_four_normal_quits() {
    let mut fixture = crate::support::Fixture::new(&unfinished_permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let mut supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (mut card_id, _) = permission_message(&fixture).await;

    for quit in 1..=4 {
        (fixture, supervisor) = fixture.restart(supervisor).await;
        let after_quit = fixture.crew_messages(session.id);
        assert_eq!(after_quit.len(), 1, "quit {quit}");
        assert_eq!(after_quit[0].delivery_attempts, 1, "quit {quit}");

        let results = supervisor.resume_all().await.expect("resume all");
        assert!(
            matches!(
                results.as_slice(),
                [(id, crewdeck_crew::ResumeOutcome::Resumed(_))] if *id == session.id
            ),
            "quit {quit}: {results:?}"
        );
        (card_id, _) = permission_message(&fixture).await;
        assert_eq!(
            fixture.crew_messages(session.id)[0].delivery_attempts,
            2,
            "quit {quit}"
        );
        let prompts = received_prompts(&fixture.log_lines());
        assert_eq!(prompts.len(), quit + 1);
        assert!(
            prompts[quit].starts_with("An earlier attempt to deliver this message did not finish."),
            "quit {quit}: {}",
            prompts[quit]
        );
    }

    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer");
    fixture.wait_for_crew_empty(session.id).await;
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_that_dies_after_deliveries_stop_is_recorded_dead_and_keeps_its_attempts() {
    let mut script = permission_script(&devin_options());
    script[0]["steps"]
        .as_array_mut()
        .expect("steps")
        .push(json!({"type":"exit"}));
    let fixture = crate::support::Fixture::new(&script).await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, _) = permission_message(&fixture).await;
    let message_id = fixture.crew_messages(session.id)[0].id;
    let recorded = fixture
        .store
        .writer()
        .start_inbox_delivery(message_id)
        .await
        .expect("a second attempt");
    assert_eq!(recorded.delivery_attempts, 2);

    supervisor.stop_deliveries();
    fixture
        .store
        .writer()
        .answer_decision(card_id, "allow", None)
        .await
        .expect("answer");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while fixture.session_row(session.id).state != crewdeck_types::SessionState::Dead {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the agent death is recorded");
    supervisor.shutdown().await;

    assert_eq!(fixture.crew_messages(session.id)[0].delivery_attempts, 2);
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recover_after_a_crash_expires_the_permission_card_left_waiting() {
    let fixture = crate::support::Fixture::new(&permission_script(&options(&[
        ("allow_once", "allow_once"),
        ("reject_once", "reject_once"),
    ])))
    .await;
    let supervisor = fixture.supervisor();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    let (card_id, message) = permission_message(&fixture).await;
    fixture.clock.advance_to(TEST_START_MS + 4_000);

    let (fixture, supervisor) = fixture.crash(supervisor).await;
    let open_ids = |fixture: &crate::support::Fixture| {
        fixture
            .store
            .reader()
            .expect("reader")
            .open_decisions(fixture.task.id)
            .expect("open decisions")
            .into_iter()
            .map(|card| card.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(open_ids(&fixture), vec![card_id]);
    assert_eq!(
        fixture.session_row(session.id).state,
        crewdeck_types::SessionState::Active
    );

    fixture.clock.advance_to(TEST_START_MS + 6_000);
    fixture.rewrite_script(&base_script(&serde_json::json!([immediate_turn()])));
    let results = supervisor
        .recover_after_restart()
        .await
        .expect("recover after restart");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, session.id);
    assert!(
        matches!(results[0].2, crewdeck_crew::ResumeOutcome::Resumed(_)),
        "{:?}",
        results[0].1
    );

    assert!(open_ids(&fixture).is_empty());
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    assert!(matches!(
        card.shape,
        CardShape::Decision {
            answer: None,
            expired_at_ms: Some(at),
            ..
        } if at == TEST_START_MS + 6_000
    ));
    assert!(
        card.body_html.contains(
            "<p>This request ended when crewdeck stopped; the crewmate will ask again if it still needs this</p>"
        ),
        "{}",
        card.body_html
    );
    let reasons = fixture
        .store
        .reader()
        .expect("reader")
        .events(fixture.task.id)
        .expect("events")
        .into_iter()
        .filter_map(|event| match event.kind {
            crewdeck_types::TaskEventKind::DecisionExpired {
                card_id: id,
                reason,
            } if id == card_id => Some(reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        reasons,
        vec![
            "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this"
                .to_owned()
        ]
    );
    assert!(
        fixture
            .assistant_messages()
            .iter()
            .all(|pending| pending.id != message.id)
    );
    fixture.stop(supervisor).await;
}

fn asking_mcp_turn(server: &str, tool: &str, rule: &str) -> serde_json::Value {
    json!([{
        "steps":[{
            "type":"mcpCall",
            "server":server,
            "tool":tool,
            "arguments":{"state":"waiting","reason":"need the user to pick a database"},
            "permission":{
                "toolCall":{
                    "toolCallId":format!("call-{tool}"),
                    "name":rule,
                    "title":format!("Calling {tool} from {server}"),
                    "_meta":{"claudeCode":{"toolName":rule}}
                },
                "options":options(&[("allow_once", "allow_once"), ("reject_once", "reject_once")])
            }
        }],
        "response":{"stopReason":"end_turn","usage":null}
    }])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crewmate_may_use_its_own_crewdeck_tools_without_a_card() {
    let fixture = crate::support::Fixture::new(&asking_mcp_turn(
        "crewdeck",
        "report_status",
        "mcp__crewdeck__report_status",
    ))
    .await;
    let supervisor = fixture.supervisor();
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");
    wait_for_turn(&mut events, session.id).await;
    let lines = fixture.log_lines();
    assert_eq!(outcome(&lines)["optionId"], "allow_once");
    let result = lines
        .iter()
        .find(|line| line["type"] == "mcpResult" && line["tool"] == "report_status")
        .expect("report_status ran");
    assert_eq!(
        result["result"]["structuredContent"]["state"], "waiting",
        "{result}"
    );
    let cards = fixture
        .store
        .reader()
        .expect("reader")
        .cards(fixture.task.id)
        .expect("cards");
    assert!(cards.is_empty(), "{cards:?}");
    assert!(
        fixture.assistant_messages().iter().all(|message| {
            !matches!(message.body, InboxMessageBody::PermissionRequested { .. })
        })
    );
    fixture.stop(supervisor).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn other_tool_permission_requests_still_become_cards() {
    for (server, tool, rule) in [
        ("github", "delete_repo", "mcp__github__delete_repo"),
        (
            "crewdeckx",
            "report_status",
            "mcp__crewdeckx__report_status",
        ),
        (
            "crewdeck_x",
            "report_status",
            "mcp__crewdeck_x__report_status",
        ),
        (
            "crewdeck__x",
            "report_status",
            "mcp__crewdeck__x__report_status",
        ),
        (
            "crewdeck",
            "report_status",
            "mcp__crewdeck__report_status_now",
        ),
        ("crewdeck", "report_status", "mcp__crewdeck__"),
        ("crewdeck", "report_status", "report_status"),
    ] {
        let fixture = crate::support::Fixture::new(&asking_mcp_turn(server, tool, rule)).await;
        let supervisor = fixture.supervisor();
        let mut events = supervisor.subscribe();
        let session = supervisor
            .spawn(fixture.spawn_request("work"))
            .await
            .expect("spawn");
        let (card_id, _) = permission_message(&fixture).await;
        let card = fixture
            .store
            .reader()
            .expect("reader")
            .card(card_id)
            .expect("card")
            .expect("card row");
        assert!(card.body_html.contains(rule), "{rule}: {}", card.body_html);
        fixture
            .store
            .writer()
            .answer_decision(card_id, "reject", None)
            .await
            .expect("answer");
        wait_for_turn(&mut events, session.id).await;
        let lines = fixture.log_lines();
        assert_eq!(outcome(&lines)["optionId"], "reject_once", "{rule}");
        assert!(
            lines
                .iter()
                .any(|line| line["type"] == "mcpRejected" && line["tool"] == tool),
            "{rule}"
        );
        fixture.stop(supervisor).await;
    }
}

fn git_in(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn turn_steps(script: &serde_json::Value) -> Vec<serde_json::Value> {
    script[0]["steps"].as_array().expect("steps").clone()
}

fn file_url(path: &Path) -> String {
    url::Url::from_file_path(path)
        .expect("file url")
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reads_in_one_of_two_linked_worktrees_resolve_to_the_assigned_tree() {
    let fixture = crate::support::Fixture::new(&read_script("unused")).await;
    let repo = fixture.dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).expect("src");
    std::fs::write(
        repo.join("src/value.rs"),
        "pub const VALUE: &str = \"base\";\n",
    )
    .expect("value");
    git_in(&repo, &["add", "src/value.rs"]);
    git_in(&repo, &["commit", "-q", "-m", "value"]);

    let trees = fixture.dir.path().join("assigned trees");
    let assigned = crewdeck_git::Git::new(repo.clone(), trees.clone())
        .create_worktree(fixture.task.id, "main")
        .await
        .expect("assigned worktree")
        .path;
    let mut sibling_name = assigned.file_name().expect("tree name").to_os_string();
    sibling_name.push(" other");
    let sibling = trees.join(sibling_name);
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside = outside_dir.path().join("other tree");
    for tree in [&sibling, &outside] {
        git_in(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &tree.to_string_lossy(),
                "main",
            ],
        );
    }
    let assigned_value = "pub const VALUE: &str = \"assigned\";\n";
    std::fs::write(assigned.join("src/value.rs"), assigned_value).expect("assigned value");
    std::fs::write(
        sibling.join("src/value.rs"),
        "pub const VALUE: &str = \"sibling\";\n",
    )
    .expect("sibling value");
    std::fs::write(
        outside.join("src/value.rs"),
        "pub const VALUE: &str = \"outside\";\n",
    )
    .expect("outside value");
    let assigned = assigned.canonicalize().expect("canonical assigned");
    let sibling = sibling.canonicalize().expect("canonical sibling");
    let outside_file = outside
        .canonicalize()
        .expect("canonical outside")
        .join("src")
        .join("value.rs");
    assert!(assigned.to_string_lossy().contains(' '));
    let mut sibling_relative = PathBuf::from("..");
    sibling_relative.push(sibling.file_name().expect("sibling name"));
    sibling_relative.push("src");
    sibling_relative.push("value.rs");

    let mut steps = turn_steps(&read_script("src/value.rs"));
    steps.extend(turn_steps(&grep_script("VALUE")));
    steps.extend(turn_steps(&fetch_script(&file_url(
        &assigned.join("src").join("value.rs"),
    ))));
    steps.extend(turn_steps(&read_script(
        &sibling_relative.to_string_lossy(),
    )));
    steps.extend(turn_steps(&fetch_script(&file_url(
        &sibling.join("src").join("value.rs"),
    ))));
    steps.extend(turn_steps(&read_script(&outside_file.to_string_lossy())));
    let script = json!([{"steps":steps,"response":{"stopReason":"end_turn","usage":null}}]);
    fixture.rewrite_script(&base_script(&script));

    let supervisor = fixture.supervisor_with_worktrees_dir(trees);
    let mut events = supervisor.subscribe();
    let session = supervisor
        .spawn(fixture.spawn_request("work"))
        .await
        .expect("spawn");

    let (card_id, _) = permission_message(&fixture).await;
    let card = fixture
        .store
        .reader()
        .expect("reader")
        .card(card_id)
        .expect("card")
        .expect("card row");
    let shown = outside_file.to_string_lossy();
    assert!(
        card.body_html.contains(shown.as_ref()),
        "{}",
        card.body_html
    );
    fixture
        .store
        .writer()
        .answer_decision(card_id, "reject", None)
        .await
        .expect("answer");
    wait_for_turn(&mut events, session.id).await;
    let cards = fixture
        .assistant_messages()
        .into_iter()
        .filter(|message| matches!(message.body, InboxMessageBody::PermissionRequested { .. }))
        .count();
    let lines = fixture.log_lines();
    let new_session = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == "session/new")
        .expect("session/new");
    let cwd = PathBuf::from(
        new_session["message"]["params"]["cwd"]
            .as_str()
            .expect("cwd"),
    )
    .canonicalize()
    .expect("canonical cwd");
    assert_eq!(cwd, assigned);
    assert_eq!(
        std::fs::read_to_string(cwd.join("src").join("value.rs")).expect("read value"),
        assigned_value
    );
    fixture.stop(supervisor).await;

    assert_eq!(cards, 1);
    let outcomes = lines
        .iter()
        .filter(|line| line["type"] == "permissionOutcome")
        .map(|line| {
            line["outcome"]["optionId"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        outcomes,
        [
            "allow_once",
            "allow_once",
            "allow_once",
            "reject_once",
            "reject_once",
            "reject_once"
        ]
    );
}

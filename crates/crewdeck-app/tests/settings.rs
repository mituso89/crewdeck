#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_app::{
    AppState, MemorySecretStore, SecretError, SecretStore, add_project, check_agents, keyboard,
    mark_key_learned, mark_key_shown, remove_anthropic_key, remove_project, save_anthropic_key,
    set_agent_model, set_claude_sign_in, set_key_bindings, set_project_care,
    set_project_reviewer_model, set_project_worker_location, settings, snapshot, submit_text,
};
use crewdeck_types::{
    AddProject, AgentKind, AgentStatus, CareLevel, ClaudeSignIn, KeyBinding, KeyState,
    RemoveProject, SetAgentModel, SetKeyBindings, SetProjectCare, SetProjectReviewerModel,
    SetWorkerLocation, SubmitText,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct EchoingSecretStore;

impl SecretStore for EchoingSecretStore {
    fn get(&self) -> Result<Option<crewdeck_acp::ApiKey>, SecretError> {
        Ok(None)
    }

    fn set(&self, key: &str) -> Result<(), SecretError> {
        Err(SecretError::Store(format!("backend rejected {key}")))
    }

    fn delete(&self) -> Result<(), SecretError> {
        Ok(())
    }
}

struct UnavailableSecretStore;

impl SecretStore for UnavailableSecretStore {
    fn get(&self) -> Result<Option<crewdeck_acp::ApiKey>, SecretError> {
        Err(SecretError::Store(
            "no secret service on this session".to_owned(),
        ))
    }

    fn set(&self, _key: &str) -> Result<(), SecretError> {
        Err(SecretError::Store(
            "no secret service on this session".to_owned(),
        ))
    }

    fn delete(&self) -> Result<(), SecretError> {
        Err(SecretError::Store(
            "no secret service on this session".to_owned(),
        ))
    }
}

fn fake_agent_binary() -> PathBuf {
    if let Some(path) = std::env::var_os("CREWDECK_FAKE_ACP_AGENT") {
        return PathBuf::from(path);
    }
    let name = if cfg!(windows) {
        "crewdeck-fake-acp-agent.exe"
    } else {
        "crewdeck-fake-acp-agent"
    };
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/debug")
        .join(name)
}

fn model_select() -> Value {
    json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"alpha",
        "options":[
            {"value":"alpha","name":"Alpha","description":"First model"},
            {"value":"beta","name":"Beta"}
        ]
    }])
}

fn signed_in_auth() -> Value {
    json!({
        "exitCode": 0,
        "stdout": "Logged in (via Devin).\n\nUser:\n  Name: Example User\n  Email: user@example.com\n"
    })
}

fn script(auth_state: Option<&str>, config_options: Value) -> Value {
    let mut script = json!({
        "initialize": {
            "close": true,
            "authMethods": [{"id":"login","name":"Log in"}],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":"fake-session"},
        "turns": [],
        "devinAuth": signed_in_auth()
    });
    if let Some(state) = auth_state {
        script["initialize"]["authStatus"] = json!(true);
        script["authStatus"] = json!({"state":state});
    }
    script["configOptions"] = config_options;
    script
}

fn write_json(path: &Path, value: &Value) {
    std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn fake_profile(agent: AgentKind, program: PathBuf, script: &Path, log: &Path) -> AgentProfile {
    let mut profile = AgentProfile::for_agent(agent);
    let mut launch = Launch::new(program);
    launch.args = vec![
        "--script".to_owned(),
        script.to_string_lossy().into_owned(),
        "--log".to_owned(),
        log.to_string_lossy().into_owned(),
    ];
    profile.launch = launch;
    profile
}

fn copy_fake_devin(dir: &Path, auth: &Value) -> PathBuf {
    let bin_dir = dir.join("devin-bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let program = bin_dir.join(if cfg!(windows) { "devin.exe" } else { "devin" });
    if std::fs::hard_link(fake_agent_binary(), &program).is_err() {
        std::fs::copy(fake_agent_binary(), &program).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
    }
    write_json(&program.with_extension("auth"), auth);
    program
}

fn fake_profiles(dir: &Path, scripts: &[(AgentKind, Value)]) -> HashMap<AgentKind, AgentProfile> {
    scripts
        .iter()
        .map(|(agent, value)| {
            let script = dir.join(format!("{}-script.json", agent.as_str()));
            let log = dir.join(format!("{}-log.jsonl", agent.as_str()));
            write_json(&script, value);
            let program = if *agent == AgentKind::Devin {
                copy_fake_devin(dir, &value["devinAuth"])
            } else {
                fake_agent_binary()
            };
            (*agent, fake_profile(*agent, program, &script, &log))
        })
        .collect()
}

fn all_fake_profiles(dir: &Path, script: &Value) -> HashMap<AgentKind, AgentProfile> {
    fake_profiles(
        dir,
        &AgentKind::ALL
            .into_iter()
            .map(|agent| (agent, script.clone()))
            .collect::<Vec<_>>(),
    )
}

fn memory_and_state(
    dir: &TempDir,
    profiles: HashMap<AgentKind, AgentProfile>,
) -> (Arc<dyn SecretStore>, AppState) {
    let memory: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let secrets = Arc::clone(&memory);
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        secrets,
        profiles,
        dir.path().join("cache"),
    )
    .unwrap();
    (memory, state)
}

fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_repo(dir: &Path) -> PathBuf {
    let repo = dir.join("project-repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(dir, &["init", "-q", repo.to_string_lossy().as_ref()]);
    repo
}

fn assert_no_key(value: &impl serde::Serialize, key: &str) {
    let serialized = serde_json::to_string(value).unwrap();
    assert!(!serialized.contains(key), "{serialized}");
}

#[tokio::test]
async fn settings_round_trip_persists_across_app_state_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let profiles = all_fake_profiles(dir.path(), &signed_in);
    let (memory, state) = memory_and_state(&dir, profiles.clone());

    let initial = settings(&state).await.unwrap();
    assert_eq!(initial.claude_sign_in, ClaudeSignIn::Subscription);
    assert_eq!(initial.anthropic_key, None);
    assert_eq!(initial.agent_models.len(), AgentKind::ALL.len());
    assert!(initial.projects.is_empty());

    let updated = set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    assert_eq!(updated.claude_sign_in, ClaudeSignIn::ApiKey);
    assert_eq!(updated.anthropic_key, Some(KeyState::Missing));
    let saved = save_anthropic_key(&state, "sk-ant-round-trip".to_owned())
        .await
        .unwrap();
    assert_eq!(saved.anthropic_key, Some(KeyState::Saved));
    let updated = set_agent_model(
        &state,
        SetAgentModel {
            agent: AgentKind::Claude,
            model: Some("claude-best".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        updated
            .agent_models
            .iter()
            .find(|model| model.agent == AgentKind::Claude)
            .unwrap()
            .model
            .as_deref(),
        Some("claude-best")
    );
    let path = dir.path().join("crewdeck.db");
    state.store.close().await;

    let reopened =
        AppState::open_with_parts(&path, memory, profiles, dir.path().join("cache")).unwrap();
    let persisted = settings(&reopened).await.unwrap();
    assert_eq!(persisted.claude_sign_in, ClaudeSignIn::ApiKey);
    assert_eq!(persisted.anthropic_key, Some(KeyState::Saved));
    assert_eq!(
        persisted
            .agent_models
            .iter()
            .find(|model| model.agent == AgentKind::Claude)
            .unwrap()
            .model
            .as_deref(),
        Some("claude-best")
    );
    let cleared = set_agent_model(
        &reopened,
        SetAgentModel {
            agent: AgentKind::Claude,
            model: None,
        },
    )
    .await
    .unwrap();
    assert!(
        cleared
            .agent_models
            .iter()
            .all(|model| model.model.is_none())
    );
    let removed = remove_anthropic_key(&reopened).await.unwrap();
    assert_eq!(removed.anthropic_key, Some(KeyState::Missing));
    let subscription = set_claude_sign_in(&reopened, ClaudeSignIn::Subscription)
        .await
        .unwrap();
    assert_eq!(subscription.anthropic_key, None);
    reopened.store.close().await;
}

#[tokio::test]
async fn saving_a_blank_or_whitespace_key_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();

    for key in ["   ", "sk ant with spaces"] {
        let error = save_anthropic_key(&state, key.to_owned())
            .await
            .unwrap_err();
        assert!(error.message.contains("whitespace"), "{}", error.message);
    }
    assert_eq!(
        settings(&state).await.unwrap().anthropic_key,
        Some(KeyState::Missing)
    );
}

#[tokio::test]
async fn a_secret_store_error_never_echoes_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(EchoingSecretStore);
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        secrets,
        HashMap::new(),
        dir.path().join("cache"),
    )
    .unwrap();
    let key = "sk-ant-error-echo-check";

    let error = save_anthropic_key(&state, key.to_owned())
        .await
        .unwrap_err();

    assert!(!error.message.contains(key), "{}", error.message);
    assert!(error.message.contains("[redacted]"), "{}", error.message);
    state.store.close().await;
}

#[tokio::test]
async fn add_project_validates_git_folders_and_remove_hides_it() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    let repo = git_repo(dir.path());

    let added = add_project(
        &state,
        AddProject {
            path: repo.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();

    assert_eq!(added.projects.len(), 1);
    assert_eq!(added.projects[0].name, "project-repo");
    assert_eq!(
        std::fs::canonicalize(&added.projects[0].repo_path).unwrap(),
        std::fs::canonicalize(&repo).unwrap()
    );
    let invalid = add_project(
        &state,
        AddProject {
            path: dir.path().join("plain").to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap_err();
    assert!(
        invalid.message.contains("does not exist")
            || invalid.message.contains("not inside a git repository"),
        "{}",
        invalid.message
    );
    let removed = remove_project(
        &state,
        RemoveProject {
            project_id: added.projects[0].id,
        },
    )
    .await
    .unwrap();
    assert!(removed.projects.is_empty());
}

#[tokio::test]
async fn set_project_worker_location_round_trips_through_settings() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    let repo = git_repo(dir.path());
    let added = add_project(
        &state,
        AddProject {
            path: repo.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let project = added.projects[0].clone();
    assert_eq!(
        project.worker_location,
        crewdeck_types::WorkerLocation::Local
    );

    let updated = set_project_worker_location(
        &state,
        SetWorkerLocation {
            project_id: project.id,
            worker_location: crewdeck_types::WorkerLocation::Cloud,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        updated.projects[0].worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );

    let reopened_settings = settings(&state).await.unwrap();
    assert_eq!(
        reopened_settings.projects[0].worker_location,
        crewdeck_types::WorkerLocation::Cloud
    );

    let missing = set_project_worker_location(
        &state,
        SetWorkerLocation {
            project_id: crewdeck_types::ProjectId::new(),
            worker_location: crewdeck_types::WorkerLocation::Cloud,
        },
    )
    .await
    .unwrap_err();
    assert!(missing.message.contains("not found"), "{}", missing.message);
    state.store.close().await;
}

async fn checked_status(script: &Value, agent: AgentKind) -> crewdeck_types::AgentStatusView {
    let dir = tempfile::tempdir().unwrap();
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), script));
    let statuses = check_agents(&state).await;
    let result = statuses
        .iter()
        .find(|status| status.agent == agent)
        .unwrap()
        .clone();
    state.store.close().await;
    result
}

#[tokio::test]
async fn check_agents_maps_signed_in_needs_sign_in_failed_and_unknown() {
    let signed_in = checked_status(
        &script(Some("authenticated"), model_select()),
        AgentKind::Claude,
    )
    .await;
    assert_eq!(signed_in.status, AgentStatus::SignedIn, "{signed_in:?}");
    assert_eq!(signed_in.detail, None);
    assert_eq!(signed_in.models.len(), 2);
    assert_eq!(signed_in.models[0].id, "alpha");
    assert_eq!(
        signed_in.models[0].description.as_deref(),
        Some("First model")
    );

    let needs_sign_in = checked_status(
        &script(Some("unauthenticated"), model_select()),
        AgentKind::Codex,
    )
    .await;
    assert_eq!(needs_sign_in.status, AgentStatus::NeedsSignIn);
    assert_eq!(
        needs_sign_in.sign_in_command.as_deref(),
        Some("codex login")
    );
    assert!(needs_sign_in.detail.is_some());

    let mut exiting = script(Some("authenticated"), model_select());
    exiting["initialize"]["exit"] = json!(true);
    let failed = checked_status(&exiting, AgentKind::Devin).await;
    assert_eq!(failed.status, AgentStatus::CheckFailed);
    assert!(
        failed
            .detail
            .as_deref()
            .is_some_and(|detail| !detail.contains('\n'))
    );

    let unknown = checked_status(&script(None, json!([])), AgentKind::Claude).await;
    assert_eq!(unknown.status, AgentStatus::Unknown);
    assert_eq!(
        unknown.detail.as_deref(),
        Some("Unknown - open a session to check")
    );
}

#[tokio::test]
async fn devin_auth_status_confirms_sign_in_even_when_acp_auth_is_empty() {
    let devin = checked_status(&script(None, json!([])), AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::SignedIn, "{devin:?}");
    assert_eq!(devin.detail, None);
    let program = devin.program_path.as_deref().unwrap_or_default();
    assert!(
        program.ends_with(if cfg!(windows) { "devin.exe" } else { "devin" }),
        "{program}"
    );
    assert_eq!(devin.install_command, None);
}

#[tokio::test]
async fn a_signed_in_devin_with_an_empty_policy_model_list_is_not_signed_out() {
    let empty_select = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"",
        "options":[]
    }]);

    let devin = checked_status(&script(None, empty_select), AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::SignedIn, "{devin:?}");
    assert!(devin.models.is_empty());
}

#[tokio::test]
async fn a_signed_in_devin_session_auth_error_is_a_check_failure_not_sign_out() {
    let mut script = script(None, model_select());
    script["sessionNew"] =
        json!({"error":{"code":-32000,"message":"session backend rejected the request"}});

    let devin = checked_status(&script, AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::CheckFailed, "{devin:?}");
    assert_eq!(
        devin.detail.as_deref(),
        Some("session backend rejected the request")
    );
    assert_eq!(devin.sign_in_command, None);
}

#[tokio::test]
async fn devin_auth_status_reports_not_signed_in() {
    let mut script = script(None, model_select());
    script["devinAuth"] = json!({
        "exitCode": 1,
        "stderr": "Not logged in. Run devin auth login."
    });

    let devin = checked_status(&script, AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::NeedsSignIn, "{devin:?}");
    assert_eq!(devin.detail.as_deref(), Some("Devin is not signed in."));
    assert_eq!(devin.sign_in_command.as_deref(), Some("devin auth login"));
    assert!(
        devin
            .program_path
            .as_deref()
            .is_some_and(|program| program.ends_with(if cfg!(windows) {
                "devin.exe"
            } else {
                "devin"
            })),
        "{devin:?}"
    );
}

#[tokio::test]
async fn an_inconclusive_devin_auth_status_with_unconfirmed_acp_sign_in_is_unknown() {
    let mut script = script(None, model_select());
    script["devinAuth"] = json!({
        "exitCode": 1,
        "stderr": "daemon failed with token-shaped-private-output"
    });

    let devin = checked_status(&script, AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::Unknown, "{devin:?}");
    assert_eq!(
        devin.detail.as_deref(),
        Some("Unknown - open a session to check")
    );
    assert_eq!(devin.models.len(), 2);
    let serialized = serde_json::to_string(&devin).unwrap();
    assert!(
        !serialized.contains("token-shaped-private-output"),
        "{serialized}"
    );
}

#[tokio::test]
async fn an_inconclusive_devin_auth_status_does_not_hide_confirmed_acp_sign_in() {
    let mut script = script(Some("authenticated"), model_select());
    script["devinAuth"] = json!({
        "exitCode": 1,
        "stderr": "daemon failed with token-shaped-private-output"
    });

    let devin = checked_status(&script, AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::SignedIn, "{devin:?}");
    assert_eq!(devin.detail, None);
    assert_eq!(devin.models.len(), 2);
    let serialized = serde_json::to_string(&devin).unwrap();
    assert!(
        !serialized.contains("token-shaped-private-output"),
        "{serialized}"
    );
}

#[tokio::test]
async fn an_inconclusive_devin_auth_status_does_not_hide_acp_sign_in_evidence() {
    let mut script = script(None, model_select());
    script["devinAuth"] = json!({
        "exitCode": 1,
        "stderr": "daemon failed with token-shaped-private-output"
    });
    script["sessionNew"] = json!({"error":{"code":-32000,"message":"Please log in"}});

    let devin = checked_status(&script, AgentKind::Devin).await;

    assert_eq!(devin.status, AgentStatus::NeedsSignIn, "{devin:?}");
    assert_eq!(devin.detail.as_deref(), Some("Please log in"));
    assert_eq!(devin.sign_in_command.as_deref(), Some("devin auth login"));
    let serialized = serde_json::to_string(&devin).unwrap();
    assert!(
        !serialized.contains("token-shaped-private-output"),
        "{serialized}"
    );
}

#[tokio::test]
async fn check_agents_maps_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let mut profiles = all_fake_profiles(dir.path(), &signed_in);
    let mut missing = AgentProfile::devin();
    missing.launch = Launch::new(dir.path().join("missing-devin"));
    profiles.insert(AgentKind::Devin, missing);
    let mut missing_node = AgentProfile::claude();
    missing_node.launch = Launch::new(dir.path().join("npx"));
    profiles.insert(AgentKind::Claude, missing_node);
    let (_memory, state) = memory_and_state(&dir, profiles);

    let statuses = check_agents(&state).await;
    let devin = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Devin)
        .unwrap();

    assert_eq!(devin.status, AgentStatus::NotInstalled);
    assert_eq!(devin.detail.as_deref(), Some("devin was not found"));
    let expected_install = if cfg!(windows) {
        "irm https://static.devin.ai/cli/setup.ps1 | iex"
    } else {
        "curl -fsSL https://cli.devin.ai/install.sh | bash"
    };
    assert_eq!(devin.install_command.as_deref(), Some(expected_install));
    assert_eq!(devin.program_path, None);

    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();
    assert_eq!(claude.status, AgentStatus::NotInstalled);
    assert_eq!(
        claude.detail.as_deref(),
        Some("Node.js not found - install it from https://nodejs.org")
    );
    assert_eq!(claude.install_command, None);
}

#[cfg(unix)]
fn write_program(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn details_with_node_first_on_path(node: &str) -> (Vec<String>, PathBuf, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    write_program(&bin.join("node"), node);
    write_program(&bin.join("npx"), "exit 1");
    let details = dir.path().join("details.json");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "adapter_details_child", "--test-threads=1"])
        .env(DETAILS_FILE, &details)
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let details = serde_json::from_slice(&std::fs::read(details).unwrap()).unwrap();
    (details, bin.join("node"), dir)
}

#[cfg(unix)]
const DETAILS_FILE: &str = "CREWDECK_TEST_DETAILS_FILE";

#[cfg(unix)]
#[tokio::test]
async fn adapter_details_child() {
    let Some(details) = std::env::var_os(DETAILS_FILE) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let profiles = [AgentProfile::claude(), AgentProfile::codex()]
        .into_iter()
        .map(|profile| (profile.agent, profile))
        .collect();
    let (_memory, state) = memory_and_state(&dir, profiles);

    let statuses = check_agents(&state).await;

    state.store.close().await;
    let adapters: Vec<_> = statuses
        .into_iter()
        .filter(|status| status.agent != AgentKind::Devin)
        .collect();
    assert!(
        adapters
            .iter()
            .all(|status| status.status == AgentStatus::CheckFailed),
        "{adapters:?}"
    );
    let found: Vec<_> = adapters
        .into_iter()
        .map(|status| status.detail.unwrap())
        .collect();
    std::fs::write(details, serde_json::to_vec(&found).unwrap()).unwrap();
}

#[cfg(unix)]
#[test]
fn an_adapter_that_fails_on_an_old_node_says_which_node_and_what_to_do() {
    let (details, node, _dir) = details_with_node_first_on_path("echo v16.20.1");

    let expected = |agent: &str, minimum: u32| {
        format!(
            "Node.js 16.20.1 is too old: the {agent} adapter needs Node.js {minimum} or newer. crewdeck found the old one at {}. Install a newer Node.js from https://nodejs.org, put it first on your PATH, then restart crewdeck.",
            node.display()
        )
    };
    assert_eq!(details, [expected("claude", 22), expected("codex", 20)]);
}

#[cfg(unix)]
#[test]
fn an_adapter_that_fails_on_a_new_or_unreadable_node_keeps_its_own_message() {
    for node in ["echo v22.23.2", "exit 1"] {
        let (details, _node, _dir) = details_with_node_first_on_path(node);

        assert_eq!(details.len(), 2);
        for detail in details {
            assert!(
                detail.starts_with("the agent failed to start: "),
                "{node}: {detail}"
            );
        }
    }
}

#[tokio::test]
async fn claude_api_key_mode_without_a_key_needs_a_key_without_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();

    let statuses = check_agents(&state).await;
    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();

    assert_eq!(claude.status, AgentStatus::NeedsSignIn);
    assert_eq!(
        claude.detail.as_deref(),
        Some("Add an Anthropic API key below.")
    );
    assert_eq!(claude.sign_in_command, None);
    let log = dir.path().join("claude-log.jsonl");
    assert!(!log.exists() || std::fs::read_to_string(log).unwrap().is_empty());
}

#[tokio::test]
async fn an_unverified_anthropic_key_is_not_reported_as_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    save_anthropic_key(&state, "sk-ant-api03-fakeTESTkey123".to_owned())
        .await
        .unwrap();

    let statuses = check_agents(&state).await;
    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();

    assert_eq!(claude.status, AgentStatus::Unknown, "{claude:?}");
    assert_eq!(
        claude.detail.as_deref(),
        Some("Unknown - open a session to check")
    );
    assert_eq!(claude.models.len(), 2);
    state.store.close().await;
}

async fn claude_with_a_saved_key(script: &Value) -> crewdeck_types::AgentStatusView {
    let dir = tempfile::tempdir().unwrap();
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), script));
    set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    save_anthropic_key(&state, "sk-ant-api03-fakeTESTkey123".to_owned())
        .await
        .unwrap();
    let statuses = check_agents(&state).await;
    state.store.close().await;
    statuses
        .into_iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap()
}

#[tokio::test]
async fn a_saved_key_is_not_judged_by_the_claude_code_login() {
    let claude = claude_with_a_saved_key(&script(Some("unauthenticated"), model_select())).await;

    assert_eq!(claude.status, AgentStatus::Unknown, "{claude:?}");
    assert_eq!(
        claude.detail.as_deref(),
        Some("Unknown - open a session to check")
    );
    assert_eq!(claude.models.len(), 2);
}

#[tokio::test]
async fn a_rejected_saved_key_says_the_key_was_not_accepted() {
    let mut rejecting = script(None, model_select());
    rejecting["sessionNew"] = json!({"error":{"code":-32000,"message":"Invalid API key"}});

    let claude = claude_with_a_saved_key(&rejecting).await;

    assert_eq!(claude.status, AgentStatus::NeedsSignIn, "{claude:?}");
    assert_eq!(
        claude.detail.as_deref(),
        Some("The saved Anthropic API key was not accepted.")
    );
    assert_eq!(claude.sign_in_command, None);
}

#[tokio::test]
async fn an_unavailable_credential_store_is_reported_not_treated_as_no_key() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(UnavailableSecretStore),
        all_fake_profiles(dir.path(), &signed_in),
        dir.path().join("cache"),
    )
    .unwrap();

    assert_eq!(settings(&state).await.unwrap().anthropic_key, None);
    let subscription = check_agents(&state).await;
    let claude = subscription
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();
    assert_eq!(claude.status, AgentStatus::SignedIn, "{claude:?}");
    std::fs::remove_file(dir.path().join("claude-log.jsonl")).unwrap();
    let view = set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    assert_eq!(view.anthropic_key, Some(KeyState::Unavailable));

    let statuses = check_agents(&state).await;
    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();
    assert_eq!(claude.status, AgentStatus::CheckFailed);
    assert_eq!(
        claude.detail.as_deref(),
        Some(
            "the operating system credential store is unavailable: no secret service on this session"
        )
    );
    assert_eq!(claude.sign_in_command, None);
    let log = dir.path().join("claude-log.jsonl");
    assert!(!log.exists() || std::fs::read_to_string(log).unwrap().is_empty());
    let devin = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Devin)
        .unwrap();
    assert_eq!(devin.status, AgentStatus::SignedIn);
    state.store.close().await;
}

#[tokio::test]
async fn the_anthropic_key_never_leaves_the_secret_store_except_to_the_agent() {
    let key = "sk-ant-distinctive-9f8e7d6c5b4a";
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let profiles = all_fake_profiles(dir.path(), &signed_in);
    let (memory, state) = memory_and_state(&dir, profiles);

    set_claude_sign_in(&state, ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    let saved = save_anthropic_key(&state, key.to_owned()).await.unwrap();
    assert_eq!(saved.anthropic_key, Some(KeyState::Saved));
    assert!(memory.get().unwrap().is_some());
    assert_no_key(&saved, key);
    assert_no_key(&settings(&state).await.unwrap(), key);
    assert_no_key(
        &set_agent_model(
            &state,
            SetAgentModel {
                agent: AgentKind::Claude,
                model: Some("claude-best".to_owned()),
            },
        )
        .await
        .unwrap(),
        key,
    );

    let project = state
        .store
        .writer()
        .create_project("secret-test", "/repos/secret-test")
        .await
        .unwrap();
    let (_task, _) = submit_text(
        &state,
        SubmitText {
            project_id: project.id,
            text: "check the secret boundary".to_owned(),
        },
    )
    .await
    .unwrap();
    let snap = snapshot(&state).await.unwrap();
    assert_no_key(&snap, key);
    let reader = state.store.reader().unwrap();
    for task in reader.tasks(project.id).unwrap() {
        assert_no_key(&reader.events(task.id).unwrap(), key);
    }
    drop(reader);

    let statuses = check_agents(&state).await;
    assert_no_key(&statuses, key);
    let claude_log = std::fs::read_to_string(dir.path().join("claude-log.jsonl")).unwrap();
    assert!(claude_log.contains(key), "{claude_log}");

    let db_path = dir.path().join("crewdeck.db");
    for suffix in ["", "-wal", "-shm"] {
        let path = PathBuf::from(format!("{}{suffix}", db_path.to_string_lossy()));
        if path.exists() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes
                    .windows(key.len())
                    .any(|window| window == key.as_bytes()),
                "{} contains the key",
                path.display()
            );
        }
    }

    let removed = remove_anthropic_key(&state).await.unwrap();
    assert_eq!(removed.anthropic_key, Some(KeyState::Missing));
    assert!(memory.get().unwrap().is_none());
    state.store.close().await;
}

#[tokio::test]
async fn keyboard_bindings_and_learned_keys_round_trip_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let (memory, state) = memory_and_state(&dir, HashMap::new());

    let initial = keyboard(&state).await.unwrap();
    assert!(initial.bindings.is_empty());
    assert!(initial.learned.is_empty());

    let bound = set_key_bindings(
        &state,
        SetKeyBindings {
            bindings: vec![KeyBinding {
                command: "board.toggle".to_owned(),
                keys: Some("Mod+Shift+B".to_owned()),
            }],
            reset: Vec::new(),
        },
    )
    .await
    .unwrap();
    assert_eq!(bound.bindings.len(), 1);
    let learned = mark_key_learned(&state, "board.toggle".to_owned())
        .await
        .unwrap();
    assert_eq!(learned.learned, vec!["board.toggle".to_owned()]);
    let shown = mark_key_shown(&state, "settings.open".to_owned())
        .await
        .unwrap();
    assert_eq!(shown.shown, vec!["settings.open".to_owned()]);
    assert_eq!(shown.learned, vec!["board.toggle".to_owned()]);
    let refused = set_key_bindings(
        &state,
        SetKeyBindings {
            bindings: vec![KeyBinding {
                command: "deck.list".to_owned(),
                keys: Some("Mod+Shift+B".to_owned()),
            }],
            reset: Vec::new(),
        },
    )
    .await;
    assert!(refused.unwrap_err().message.contains("already bound"));
    let path = dir.path().join("crewdeck.db");
    state.store.close().await;

    let reopened =
        AppState::open_with_parts(&path, memory, HashMap::new(), dir.path().join("cache")).unwrap();
    let persisted = keyboard(&reopened).await.unwrap();
    assert_eq!(
        persisted.bindings,
        vec![KeyBinding {
            command: "board.toggle".to_owned(),
            keys: Some("Mod+Shift+B".to_owned()),
        }]
    );
    assert_eq!(persisted.learned, vec!["board.toggle".to_owned()]);
    assert_eq!(persisted.shown, vec!["settings.open".to_owned()]);
    let reset = set_key_bindings(
        &reopened,
        SetKeyBindings {
            bindings: Vec::new(),
            reset: vec!["board.toggle".to_owned()],
        },
    )
    .await
    .unwrap();
    assert!(reset.bindings.is_empty());
}

#[tokio::test]
async fn project_care_and_reviewer_model_change_from_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let repo = git_repo(dir.path());
    let (_, state) = memory_and_state(&dir, HashMap::new());
    let view = add_project(
        &state,
        AddProject {
            path: repo.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    let project_id = view.projects[0].id;
    assert_eq!(view.projects[0].care, CareLevel::Default);

    let view = set_project_care(
        &state,
        SetProjectCare {
            project_id,
            care: CareLevel::Quick,
        },
    )
    .await
    .unwrap();
    assert_eq!(view.projects[0].care, CareLevel::Quick);
    let view = set_project_reviewer_model(
        &state,
        SetProjectReviewerModel {
            project_id,
            model: Some("opus".to_owned()),
        },
    )
    .await
    .unwrap();
    assert_eq!(view.projects[0].reviewer_model.as_deref(), Some("opus"));

    let error = set_project_reviewer_model(
        &state,
        SetProjectReviewerModel {
            project_id,
            model: Some(view.crew_model.clone()),
        },
    )
    .await
    .unwrap_err();
    assert!(
        error
            .message
            .contains("the reviewer model cannot be the crew model"),
        "{error:?}"
    );
    let view = settings(&state).await.unwrap();
    assert_eq!(view.projects[0].reviewer_model.as_deref(), Some("opus"));
    state.store.close().await;
}

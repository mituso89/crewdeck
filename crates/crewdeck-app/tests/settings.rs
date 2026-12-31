#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crewdeck_acp::{AgentProfile, Launch};
use crewdeck_app::{AppState, keyboard, mark_key_learned, mark_key_shown, set_key_bindings};
use crewdeck_core::{LEGACY_ANTHROPIC_KEY, MemorySecretStore, SecretError, SecretStore};
use crewdeck_types::{
    AddProject, AgentKind, AgentModel, AgentStatus, AgentStatusView, CardId, CardShape,
    CardSharing, CareLevel, CoreCommand, KeyBinding, KeyState, ProjectCommand, RemoveProject,
    SecretText, SetFinishMode, SetKeyBindings, SetProjectAgent, SetProjectBuilderModel,
    SetProjectCare, SetProjectReviewerModel, SetShareCards, SetWorkerLocation, SettingsView,
    ShareCard, SharedCard,
};
use serde_json::{Value, json};
use tempfile::TempDir;

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    add_project(input: AddProject) -> Settings(SettingsView) = CoreCommand::AddProject(input);
    card_sharing(card_id: CardId) -> CardSharing(CardSharing) = CoreCommand::CardSharing { card_id };
    check_agent(agent: AgentKind) -> AgentStatus(AgentStatusView) = CoreCommand::CheckAgent { agent };
    check_agents() -> AgentStatuses(Vec<AgentStatusView>) = CoreCommand::CheckAgents;
    first_start() -> FirstStart(bool) = CoreCommand::FirstStart;
    forget_command(input: ProjectCommand) -> Settings(SettingsView) = CoreCommand::ForgetCommand(input);
    remember_command(input: ProjectCommand) -> Settings(SettingsView) = CoreCommand::RememberCommand(input);
    remove_anthropic_key() -> Settings(SettingsView) = CoreCommand::RemoveAnthropicKey;
    remove_card_link(card_id: CardId) -> Settings(SettingsView) = CoreCommand::RemoveCardLink { card_id };
    remove_project(input: RemoveProject) -> Settings(SettingsView) = CoreCommand::RemoveProject(input);
    set_project_agent(input: SetProjectAgent) -> Settings(SettingsView) = CoreCommand::SetProjectAgent(input);
    set_project_builder_model(input: SetProjectBuilderModel) -> Settings(SettingsView) = CoreCommand::SetProjectBuilderModel(input);
    set_project_care(input: SetProjectCare) -> Settings(SettingsView) = CoreCommand::SetProjectCare(input);
    set_project_finish_mode(input: SetFinishMode) -> Settings(SettingsView) = CoreCommand::SetProjectFinishMode(input);
    set_project_reviewer_model(input: SetProjectReviewerModel) -> Settings(SettingsView) = CoreCommand::SetProjectReviewerModel(input);
    set_project_worker_location(input: SetWorkerLocation) -> Settings(SettingsView) = CoreCommand::SetProjectWorkerLocation(input);
    set_share_cards(input: SetShareCards) -> Settings(SettingsView) = CoreCommand::SetShareCards(input);
    settings() -> Settings(SettingsView) = CoreCommand::Settings;
    share_card(input: ShareCard) -> SharedCard(SharedCard) = CoreCommand::ShareCard(input);
}

struct UnavailableSecretStore;

fn no_secret_service() -> SecretError {
    SecretError("no secret service on this session".to_owned())
}

impl SecretStore for UnavailableSecretStore {
    fn save(&self, _entry: &str, _value: &SecretText) -> Result<(), SecretError> {
        Err(no_secret_service())
    }

    fn read(&self, _entry: &str) -> Result<Option<SecretText>, SecretError> {
        Err(no_secret_service())
    }

    fn delete(&self, _entry: &str) -> Result<(), SecretError> {
        Err(no_secret_service())
    }
}

struct CountingSecretStore {
    inner: Arc<dyn SecretStore>,
    reads: AtomicUsize,
}

impl CountingSecretStore {
    fn new(inner: Arc<dyn SecretStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            reads: AtomicUsize::new(0),
        })
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl SecretStore for CountingSecretStore {
    fn save(&self, entry: &str, value: &SecretText) -> Result<(), SecretError> {
        self.inner.save(entry, value)
    }

    fn read(&self, entry: &str) -> Result<Option<SecretText>, SecretError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.read(entry)
    }

    fn delete(&self, entry: &str) -> Result<(), SecretError> {
        self.inner.delete(entry)
    }
}

fn save_legacy_key(memory: &MemorySecretStore) {
    memory
        .save(LEGACY_ANTHROPIC_KEY, &SecretText::new("old-key".to_owned()))
        .unwrap();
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
) -> (Arc<MemorySecretStore>, AppState) {
    let memory = Arc::new(MemorySecretStore::default());
    let secrets: Arc<dyn SecretStore> = Arc::<MemorySecretStore>::clone(&memory);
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

#[tokio::test]
async fn settings_round_trip_persists_across_app_state_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let profiles = all_fake_profiles(dir.path(), &signed_in);
    let (memory, state) = memory_and_state(&dir, profiles.clone());

    let initial = settings(&state).await.unwrap();
    assert_eq!(initial.anthropic_key, None);
    assert!(initial.projects.is_empty());

    save_legacy_key(&memory);
    let path = dir.path().join("crewdeck.db");
    state.core.store.close().await;

    let reopened =
        AppState::open_with_parts(&path, memory, profiles, dir.path().join("cache")).unwrap();
    let persisted = settings(&reopened).await.unwrap();
    assert_eq!(persisted.anthropic_key, Some(KeyState::Saved));
    let removed = remove_anthropic_key(&reopened).await.unwrap();
    assert_eq!(removed.anthropic_key, None);
    reopened.core.store.close().await;
}

fn state_with_secrets(dir: &TempDir, secrets: Arc<dyn SecretStore>) -> AppState {
    AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        secrets,
        HashMap::new(),
        dir.path().join("cache"),
    )
    .unwrap()
}

#[tokio::test]
async fn reading_the_settings_again_does_not_ask_the_key_store_again() {
    let dir = tempfile::tempdir().unwrap();
    let memory = Arc::new(MemorySecretStore::default());
    save_legacy_key(&memory);
    let secrets = CountingSecretStore::new(memory);
    let state = state_with_secrets(&dir, Arc::<CountingSecretStore>::clone(&secrets));

    for _ in 0..3 {
        assert_eq!(
            settings(&state).await.unwrap().anthropic_key,
            Some(KeyState::Saved)
        );
    }
    assert_eq!(secrets.reads(), 1);

    let removed = remove_anthropic_key(&state).await.unwrap();
    assert_eq!(removed.anthropic_key, None);
    assert_eq!(settings(&state).await.unwrap().anthropic_key, None);
    state.core.store.close().await;
}

#[tokio::test]
async fn a_key_store_that_did_not_answer_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = CountingSecretStore::new(Arc::new(UnavailableSecretStore));
    let state = state_with_secrets(&dir, Arc::<CountingSecretStore>::clone(&secrets));

    for _ in 0..3 {
        settings(&state).await.unwrap();
    }
    assert_eq!(secrets.reads(), 1);
    state.core.store.close().await;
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
async fn set_project_agent_updates_the_project_settings_view() {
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
    assert_eq!(added.projects[0].crew_agent, AgentKind::Devin);

    let updated = set_project_agent(
        &state,
        SetProjectAgent {
            project_id: added.projects[0].id,
            agent: AgentKind::Codex,
        },
    )
    .await
    .unwrap();

    assert_eq!(updated.projects[0].crew_agent, AgentKind::Codex);
    state.core.store.close().await;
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
    state.core.store.close().await;
}

#[tokio::test]
async fn set_project_finish_mode_round_trips_through_settings() {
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
    assert_eq!(project.finish_mode, crewdeck_types::FinishMode::Land);

    set_project_finish_mode(
        &state,
        SetFinishMode {
            project_id: project.id,
            finish_mode: crewdeck_types::FinishMode::PullRequest,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        settings(&state).await.unwrap().projects[0].finish_mode,
        crewdeck_types::FinishMode::PullRequest
    );
    state.core.store.close().await;
}

#[tokio::test]
async fn sharing_cards_is_off_until_settings_turn_it_on_and_shared_cards_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, mut state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    let no_gh = dir.path().join("no-gh");
    std::fs::create_dir(&no_gh).unwrap();
    let core = Arc::get_mut(&mut state.core).unwrap();
    core.forge = core.forge.clone().with_gh_search_path(no_gh);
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
    assert!(!project.share_cards);
    let writer = state.core.store.writer();
    let task = writer.create_task(project.id, "work", "").await.unwrap();
    let card = writer
        .emit_card(task.id, "Findings", "<p>x</p>", CardShape::Note)
        .await
        .unwrap();
    let refused = card_sharing(&state, card.id).await.unwrap_err();
    assert!(refused.message.contains("off"), "{}", refused.message);

    let input = |on| SetShareCards {
        project_id: project.id,
        on,
    };
    let on = set_share_cards(&state, input(true)).await.unwrap();
    assert!(on.projects[0].share_cards);
    assert!(on.shared_cards.is_empty());
    let missing = card_sharing(&state, card.id).await.unwrap_err();
    assert!(
        missing.message.contains("https://cli.github.com"),
        "{}",
        missing.message
    );

    writer
        .begin_card_share(card.id, "someone".to_owned())
        .await
        .unwrap();
    let off = set_share_cards(&state, input(false)).await.unwrap();
    assert!(!off.projects[0].share_cards);
    assert_eq!(off.shared_cards.len(), 1);
    assert_eq!(off.shared_cards[0].title, "Findings");
    let kept = remove_card_link(&state, card.id).await.unwrap_err();
    assert!(
        kept.message.contains("https://cli.github.com"),
        "{}",
        kept.message
    );
    assert_eq!(settings(&state).await.unwrap().shared_cards.len(), 1);
    state.core.store.close().await;
}

fn install_fake_gh(bin: &Path, state: &Path, log: &Path) {
    let built = Command::new(env!("CARGO"))
        .args(["build", "--locked", "-p", "crewdeck-forge", "--bins"])
        .status()
        .unwrap();
    assert!(built.success());
    let program = format!("crewdeck-fake-gh{}", std::env::consts::EXE_SUFFIX);
    std::fs::create_dir_all(bin).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_BIN_EXE_crewdeck")).with_file_name(program),
        bin.join(format!("gh{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    write_json(
        &bin.join("crewdeck-fake-gh-config.json"),
        &json!({ "state": state, "log": log }),
    );
}

const GH_HOME: &str = "CREWDECK_TEST_GH_HOME";

#[test]
fn sharing_finds_gh_in_an_install_folder_outside_the_inherited_path() {
    let home = tempfile::tempdir().unwrap();
    let gh_state = home.path().join("gh-state.json");
    write_json(&gh_state, &json!({ "account": "found-by-lookup" }));
    install_fake_gh(
        &home.path().join(".local").join("bin"),
        &gh_state,
        &home.path().join("gh-log.jsonl"),
    );
    let empty = home.path().join("empty");
    std::fs::create_dir(&empty).unwrap();

    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sharing_with_a_short_path_child", "--nocapture"])
        .env(GH_HOME, home.path())
        .env("PATH", &empty)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("SHELL", home.path().join("no-shell"))
        .output()
        .unwrap();

    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}{errors}");
    assert!(text.contains("1 passed"), "{text}{errors}");
    let log = std::fs::read_to_string(home.path().join("gh-log.jsonl")).unwrap();
    assert!(log.contains("POST"), "{log}");
    assert!(log.contains("DELETE"), "{log}");
}

#[tokio::test]
async fn sharing_with_a_short_path_child() {
    if std::env::var_os(GH_HOME).is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (_memory, state) = memory_and_state(&dir, HashMap::new());
    let writer = state.core.store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    writer
        .set_project_share_cards(project.id, true)
        .await
        .unwrap();
    let task = writer.create_task(project.id, "work", "").await.unwrap();
    let card = writer
        .emit_card(task.id, "Findings", "<p>x</p>", CardShape::Note)
        .await
        .unwrap();

    let CardSharing::Preview { preview } = card_sharing(&state, card.id).await.unwrap() else {
        unreachable!("the card is not shared yet");
    };
    assert_eq!(preview.account, "found-by-lookup");
    let input = ShareCard {
        card_id: card.id,
        preview,
    };
    assert!(share_card(&state, input).await.unwrap().url.is_some());
    let after = remove_card_link(&state, card.id).await.unwrap();
    assert!(after.shared_cards.is_empty());
    state.core.store.close().await;
}

#[tokio::test]
async fn settings_open_while_a_link_is_created_and_then_list_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_memory, mut state) = memory_and_state(&dir, HashMap::new());
    let gh_state = dir.path().join("gh-state.json");
    let gh_log = dir.path().join("gh-log.jsonl");
    write_json(&gh_state, &json!({ "gistMode": "createsWhenReleased" }));
    let gh = dir.path().join("gh-bin");
    install_fake_gh(&gh, &gh_state, &gh_log);
    let core = Arc::get_mut(&mut state.core).unwrap();
    core.forge = core.forge.clone().with_gh_search_path(gh);
    let writer = state.core.store.writer();
    let project = writer.create_project("demo", "/repos/demo").await.unwrap();
    writer
        .set_project_share_cards(project.id, true)
        .await
        .unwrap();
    let task = writer.create_task(project.id, "work", "").await.unwrap();
    let card = writer
        .emit_card(task.id, "Findings", "<p>x</p>", CardShape::Note)
        .await
        .unwrap();
    let CardSharing::Preview { preview } = card_sharing(&state, card.id).await.unwrap() else {
        unreachable!("the card is not shared yet");
    };

    let share = share_card(
        &state,
        ShareCard {
            card_id: card.id,
            preview,
        },
    );
    let (shared, ()) = tokio::join!(share, async {
        while !std::fs::read_to_string(&gh_log)
            .unwrap_or_default()
            .contains("POST")
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let during = settings(&state).await.unwrap();
        assert_eq!(during.creating_link, Some(card.id));
        assert_eq!(during.shared_cards.len(), 1);
        assert_eq!(during.shared_cards[0].url, None);
        write_json(&gh_state, &json!({ "gistMode": "works" }));
    });

    let shared = shared.unwrap();
    assert!(shared.url.is_some());
    let after = settings(&state).await.unwrap();
    assert_eq!(after.creating_link, None);
    assert_eq!(after.shared_cards, [shared]);
    state.core.store.close().await;
}

#[tokio::test]
async fn first_start_ends_for_good_with_the_first_project() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    assert!(first_start(&state).await.unwrap());

    state
        .core
        .store
        .writer()
        .record_assistant_session(AgentKind::Devin, "session-1".to_owned())
        .await
        .unwrap();
    assert!(first_start(&state).await.unwrap());

    let repo = git_repo(dir.path());
    let added = add_project(
        &state,
        AddProject {
            path: repo.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    assert!(!first_start(&state).await.unwrap());

    remove_project(
        &state,
        RemoveProject {
            project_id: added.projects[0].id,
        },
    )
    .await
    .unwrap();
    assert!(!first_start(&state).await.unwrap());
    state.core.store.close().await;
}

#[tokio::test]
async fn check_agent_starts_only_the_agent_it_was_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));

    let devin = check_agent(&state, AgentKind::Devin).await.unwrap();

    assert_eq!(devin.agent, AgentKind::Devin);
    assert_eq!(devin.status, AgentStatus::SignedIn, "{devin:?}");
    assert!(dir.path().join("devin-log.jsonl").exists());
    assert!(!dir.path().join("claude-log.jsonl").exists());
    assert!(!dir.path().join("codex-log.jsonl").exists());
    state.core.store.close().await;
}

async fn checked_status(script: &Value, agent: AgentKind) -> AgentStatusView {
    let dir = tempfile::tempdir().unwrap();
    let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), script));
    let statuses = check_agents(&state).await.unwrap();
    let result = statuses
        .iter()
        .find(|status| status.agent == agent)
        .unwrap()
        .clone();
    state.core.store.close().await;
    result
}

#[test]
fn asking_the_core_leaves_most_of_the_stack_free() {
    const USUAL_STACK: usize = 2 * 1024 * 1024;

    let asking = async {
        let dir = tempfile::tempdir().unwrap();
        let signed_in = script(Some("authenticated"), model_select());
        let (_memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
        assert!(first_start(&state).await.unwrap());
        assert!(settings(&state).await.unwrap().projects.is_empty());
        assert_eq!(check_agents(&state).await.unwrap().len(), 3);
        state.core.store.close().await;
    };
    std::thread::Builder::new()
        .stack_size(USUAL_STACK / 2)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(asking);
        })
        .unwrap()
        .join()
        .unwrap();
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

    let statuses = check_agents(&state).await.unwrap();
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

    let statuses = check_agents(&state).await.unwrap();

    state.core.store.close().await;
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

fn claude_launch_env(dir: &Path) -> Value {
    let log = std::fs::read_to_string(dir.join("claude-log.jsonl")).unwrap();
    let first = log.lines().next().unwrap();
    serde_json::from_str::<Value>(first).unwrap()["env"].clone()
}

#[tokio::test]
async fn a_saved_legacy_anthropic_key_is_not_passed_to_claude() {
    let dir = tempfile::tempdir().unwrap();
    let signed_in = script(Some("authenticated"), model_select());
    let (memory, state) = memory_and_state(&dir, all_fake_profiles(dir.path(), &signed_in));
    save_legacy_key(&memory);

    let statuses = check_agents(&state).await.unwrap();
    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();

    assert_eq!(claude.status, AgentStatus::SignedIn, "{claude:?}");
    let env = claude_launch_env(dir.path());
    assert_eq!(env["ANTHROPIC_API_KEY"], json!(""));
    assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], json!(""));
    state.core.store.close().await;
}

#[tokio::test]
async fn an_unavailable_credential_store_hides_the_key_and_does_not_affect_sign_in_checks() {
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
    let statuses = check_agents(&state).await.unwrap();
    let claude = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Claude)
        .unwrap();
    assert_eq!(claude.status, AgentStatus::SignedIn, "{claude:?}");
    let devin = statuses
        .iter()
        .find(|status| status.agent == AgentKind::Devin)
        .unwrap();
    assert_eq!(devin.status, AgentStatus::SignedIn);
    state.core.store.close().await;
}

#[tokio::test]
async fn an_unavailable_credential_store_is_reported_after_api_key_sign_in_was_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crewdeck.db");
    let (memory, state) = memory_and_state(&dir, HashMap::new());
    state.core.store.close().await;
    drop(state);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE app_settings SET claude_sign_in = 'api_key'", [])
        .unwrap();
    let open = |secrets: Arc<dyn SecretStore>| {
        AppState::open_with_parts(&path, secrets, HashMap::new(), dir.path().join("cache")).unwrap()
    };

    let unavailable = open(Arc::new(UnavailableSecretStore));
    assert_eq!(
        settings(&unavailable).await.unwrap().anthropic_key,
        Some(KeyState::Unavailable)
    );
    unavailable.core.store.close().await;

    let available = open(memory);
    assert_eq!(settings(&available).await.unwrap().anthropic_key, None);
    available.core.store.close().await;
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
    state.core.store.close().await;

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
    assert_eq!(
        view.crew_models,
        [
            (AgentKind::Devin, Some("swe-2")),
            (AgentKind::Claude, Some("opus")),
            (AgentKind::Codex, None),
        ]
        .map(|(agent, model)| AgentModel {
            agent,
            model: model.map(str::to_owned),
        })
    );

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

    let view = set_project_reviewer_model(
        &state,
        SetProjectReviewerModel {
            project_id,
            model: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(view.projects[0].reviewer_model, None);

    for model in [Some("claude-opus-5-6".to_owned()), None] {
        let view = set_project_builder_model(
            &state,
            SetProjectBuilderModel {
                project_id,
                model: model.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(view.projects[0].claude_builder_model, model);
    }
    state.core.store.close().await;
}

#[tokio::test]
async fn remembered_commands_are_listed_added_refused_and_deleted_per_project() {
    let dir = tempfile::tempdir().unwrap();
    let (_, state) = memory_and_state(&dir, HashMap::new());
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let view = add_project(
        &state,
        AddProject {
            path: repo.to_string_lossy().into_owned(),
        },
    )
    .await
    .unwrap();
    assert!(view.remembered_commands.is_empty());
    let input = |command: &str| ProjectCommand {
        project_id: view.projects[0].id,
        command: command.to_owned(),
    };

    let added = remember_command(&state, input("npm test")).await.unwrap();
    assert_eq!(added.remembered_commands.len(), 1);
    assert_eq!(added.remembered_commands[0].command, "npm test");
    let refused = remember_command(&state, input("npm test | tee log"))
        .await
        .unwrap_err();
    assert!(
        refused.message.contains("cannot be remembered"),
        "{refused:?}"
    );
    let deleted = forget_command(&state, input("npm test")).await.unwrap();
    assert!(deleted.remembered_commands.is_empty());
}

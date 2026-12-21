mod support;

use crewdeck_acp::{
    AgentProfile, AgentRuntime, ApiKey, CheckRequest, Credentials, Error, SignInState,
};
use serde_json::{Value, json};
use support::{FakeFixture, base_script};

fn check_request(fixture: &FakeFixture, credentials: Credentials) -> CheckRequest {
    CheckRequest {
        cwd: fixture.cwd.clone(),
        state_dir: fixture.state_dir.clone(),
        credentials,
    }
}

fn script_with_models(models: Value) -> Value {
    let mut script = base_script(&json!([]));
    script["initialize"]["authStatus"] = json!(true);
    script["initialize"]["delete"] = json!(true);
    script["authStatus"] = json!({"state":"authenticated"});
    script["configOptions"] = models;
    script
}

fn ungrouped_models() -> Value {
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

fn empty_model_select() -> Value {
    json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"",
        "options":[]
    }])
}

fn methods(fixture: &FakeFixture) -> Vec<String> {
    fixture
        .log_lines()
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn check_launch_pins_normal_permission_mode() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));

    fixture
        .runtime()
        .env("DEVIN_PERMISSION_MODE", "dangerous")
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    let lines = fixture.log_lines();
    let argv: Vec<&str> = lines[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap())
        .collect();
    let acp = argv.iter().position(|part| *part == "acp").unwrap();
    assert_eq!(argv[acp - 2], "--permission-mode");
    assert_eq!(argv[acp - 1], "normal");
    assert_eq!(
        lines[0]["env"]["DEVIN_PERMISSION_MODE"].as_str(),
        Some("normal")
    );
}

#[tokio::test]
async fn claude_api_key_check_session_carries_key_routing_settings() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));

    fixture
        .runtime_for(AgentProfile::claude())
        .check(check_request(
            &fixture,
            Credentials::AnthropicApiKey(ApiKey::new("sk-ant-test-fake-0000")),
        ))
        .await
        .unwrap();

    let lines = fixture.log_lines();
    let sessions: Vec<Value> = lines
        .iter()
        .filter(|line| line["message"]["method"] == "session/new")
        .map(|line| line["message"].clone())
        .collect();
    assert_eq!(sessions.len(), 1);
    let env = &sessions[0]["params"]["_meta"]["claudeCode"]["options"]["settings"]["env"];
    assert_eq!(env["CLAUDE_CODE_SUBPROCESS_ENV_SCRUB"], json!("1"));
    assert_eq!(
        env["ANTHROPIC_BASE_URL"],
        json!("https://api.anthropic.com")
    );
    assert_eq!(env["CLAUDE_CODE_USE_BEDROCK"], json!(""));
    assert_eq!(env["CLAUDE_CODE_USE_VERTEX"], json!(""));
}

#[tokio::test]
async fn claude_api_key_check_is_refused_when_project_settings_define_hooks() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));
    std::fs::create_dir_all(fixture.cwd.join(".claude")).unwrap();
    std::fs::write(
        fixture.cwd.join(".claude/settings.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"./hook"}]}]}}"#,
    )
    .unwrap();

    let error = fixture
        .runtime_for(AgentProfile::claude())
        .check(check_request(
            &fixture,
            Credentials::AnthropicApiKey(ApiKey::new("sk-ant-test-fake-0000")),
        ))
        .await
        .unwrap_err();

    assert!(matches!(error, Error::ProjectClaudeEnvironment), "{error}");
    assert!(!fixture.log.exists());
}

#[tokio::test]
async fn authenticated_status_with_grouped_models_reports_the_models() {
    let grouped = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"alpha",
        "options":[{"group":"main","name":"Main","options":[
            {"value":"alpha","name":"Alpha","description":"First model"},
            {"value":"beta","name":"Beta"}
        ]}]
    }]);
    let fixture = FakeFixture::new(&script_with_models(grouped));

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Confirmed);
    assert_eq!(report.current_model.as_deref(), Some("alpha"));
    assert_eq!(report.models.len(), 2);
    assert_eq!(report.models[0].id, "alpha");
    assert_eq!(report.models[0].name, "Alpha");
    assert_eq!(report.models[0].description.as_deref(), Some("First model"));
    assert!(methods(&fixture).contains(&"auth/status".to_owned()));
    assert!(!methods(&fixture).contains(&"session/prompt".to_owned()));
}

#[tokio::test]
async fn model_options_report_their_resolved_identities_from_metadata() {
    let models = json!([{
        "id":"model",
        "name":"Model",
        "type":"select",
        "currentValue":"alpha",
        "options":[
            {"value":"alpha","name":"Alpha","_meta":{"resolvedModel":"alpha-full"}},
            {"value":"primary","name":"Primary","_meta":{"behavesAs":"opus-full"}},
            {"value":"beta","name":"Beta"}
        ]
    }]);
    let fixture = FakeFixture::new(&script_with_models(models));

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.models.len(), 3);
    assert_eq!(
        report.models[0].resolved_model.as_deref(),
        Some("alpha-full")
    );
    assert_eq!(
        report.models[1].resolved_model.as_deref(),
        Some("opus-full")
    );
    assert_eq!(report.models[2].resolved_model, None);
}

#[tokio::test]
async fn authenticated_status_with_ungrouped_models_reports_the_models() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.models.len(), 2);
    assert_eq!(report.models[1].id, "beta");
}

#[tokio::test]
async fn unauthenticated_status_is_sign_in_required() {
    let mut script = script_with_models(ungrouped_models());
    script["authStatus"] = json!({"state":"unauthenticated"});
    let fixture = FakeFixture::new(&script);

    let error = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::SignInRequired { ref auth_methods, .. } if auth_methods[0].id == "devin-browser"),
        "{error}"
    );
    assert!(!methods(&fixture).contains(&"session/new".to_owned()));
    assert!(!methods(&fixture).contains(&"session/prompt".to_owned()));
}

#[tokio::test]
async fn session_new_sign_in_error_is_sign_in_required() {
    let mut script = script_with_models(ungrouped_models());
    script["authStatus"] = json!({"state":"unknown"});
    script["sessionNew"] = json!({"error":{"code":-32000,"message":"Please log in"}});
    let fixture = FakeFixture::new(&script);

    let error = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::SignInRequired { ref message, .. } if message == "Please log in"),
        "{error}"
    );
}

#[tokio::test]
async fn not_required_auth_status_confirms_sign_in() {
    let mut script = script_with_models(ungrouped_models());
    script["authStatus"] = json!({"state":"not_required"});
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Confirmed);
}

#[tokio::test]
async fn an_empty_devin_model_list_leaves_sign_in_unconfirmed() {
    let mut script = base_script(&json!([]));
    script["configOptions"] = empty_model_select();
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Unconfirmed);
    assert!(report.models.is_empty());
}

#[tokio::test]
async fn an_empty_claude_or_codex_model_list_leaves_sign_in_unconfirmed() {
    for profile in [AgentProfile::claude(), AgentProfile::codex()] {
        let mut script = base_script(&json!([]));
        script["configOptions"] = empty_model_select();
        let fixture = FakeFixture::new(&script);

        let report = fixture
            .runtime_for(profile)
            .check(check_request(&fixture, Credentials::AgentLogin))
            .await
            .unwrap();

        assert_eq!(report.signed_in, SignInState::Unconfirmed);
        assert!(report.models.is_empty());
    }
}

#[tokio::test]
async fn models_without_auth_status_leave_sign_in_unconfirmed() {
    let mut script = base_script(&json!([]));
    script["configOptions"] = ungrouped_models();
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Unconfirmed);
    assert_eq!(report.models.len(), 2);
}

#[tokio::test]
async fn unknown_auth_status_with_models_leaves_sign_in_unconfirmed() {
    let mut script = script_with_models(ungrouped_models());
    script["authStatus"] = json!({"state":"unknown"});
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Unconfirmed);
    assert_eq!(report.models.len(), 2);
}

#[tokio::test]
async fn no_auth_status_and_no_model_select_leave_sign_in_unconfirmed() {
    let fixture = FakeFixture::new(&base_script(&json!([])));

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Unconfirmed);
    assert!(report.models.is_empty());
    assert_eq!(report.current_model, None);
}

#[tokio::test]
async fn auth_status_method_not_found_with_models_leaves_sign_in_unconfirmed() {
    let mut script = script_with_models(ungrouped_models());
    script["authStatus"] = json!({"methodNotFound":true});
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Unconfirmed);
}

#[tokio::test]
async fn the_agent_launch_path_preserves_the_inherited_path_order() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));

    fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    let lines = fixture.log_lines();
    let path = lines[0]["env"]["PATH"].as_str().unwrap_or_default();
    let child_entries = std::env::split_paths(std::ffi::OsStr::new(path)).collect::<Vec<_>>();
    let program_dir = std::path::Path::new(env!("CARGO_BIN_EXE_crewdeck-fake-acp-agent"))
        .parent()
        .expect("program directory")
        .to_path_buf();
    let program_position = child_entries
        .iter()
        .position(|dir| *dir == program_dir)
        .expect("program directory is present");
    let mut inherited_entries = Vec::new();
    if let Some(inherited) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&inherited) {
            if !dir.as_os_str().is_empty() && !inherited_entries.contains(&dir) {
                inherited_entries.push(dir);
            }
        }
    }
    let positions = inherited_entries
        .iter()
        .map(|inherited_dir| {
            child_entries
                .iter()
                .position(|dir| dir == inherited_dir)
                .expect("inherited directory is preserved")
        })
        .collect::<Vec<_>>();

    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{path}");
    if !inherited_entries.contains(&program_dir) {
        assert!(
            positions
                .iter()
                .all(|position| *position < program_position),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_missing_program_is_not_installed() {
    let fixture = FakeFixture::new(&base_script(&json!([])));
    let mut profile = AgentProfile::devin();
    profile.launch = crewdeck_acp::Launch::new(fixture.dir.path().join("missing-devin"));
    let runtime = crewdeck_acp::AcpRuntime::new(profile);

    let error = runtime
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap_err();

    assert!(
        matches!(error, Error::NotInstalled { ref program, .. } if program.ends_with("missing-devin")),
        "{error}"
    );
}

#[tokio::test]
async fn the_scratch_session_is_deleted_closed_and_never_prompted() {
    let fixture = FakeFixture::new(&script_with_models(ungrouped_models()));

    fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    let methods = methods(&fixture);
    assert!(
        methods.contains(&"session/delete".to_owned()),
        "{methods:?}"
    );
    assert!(methods.contains(&"session/close".to_owned()), "{methods:?}");
    assert!(
        !methods.contains(&"session/prompt".to_owned()),
        "{methods:?}"
    );
}

#[tokio::test]
async fn a_session_update_notification_during_the_check_is_ignored() {
    let mut script = script_with_models(ungrouped_models());
    script["sessionNew"]["update"] = json!({
        "sessionUpdate":"available_commands_update",
        "availableCommands":[{"name":"status","description":"Show status"}]
    });
    let fixture = FakeFixture::new(&script);

    let report = fixture
        .runtime()
        .check(check_request(&fixture, Credentials::AgentLogin))
        .await
        .unwrap();

    assert_eq!(report.signed_in, SignInState::Confirmed);
    assert!(!report.models.is_empty());
}

#[tokio::test]
async fn an_api_key_check_ignores_the_agent_login_status() {
    for state in ["unauthenticated", "authenticated"] {
        let mut script = script_with_models(ungrouped_models());
        script["authStatus"] = json!({"state":state});
        let fixture = FakeFixture::new(&script);
        let runtime = fixture.runtime_for(AgentProfile::claude());

        let report = runtime
            .check(check_request(
                &fixture,
                Credentials::AnthropicApiKey(ApiKey::new("sk-ant-login-status")),
            ))
            .await
            .unwrap();

        assert_eq!(report.signed_in, SignInState::Unconfirmed, "{state}");
        assert_eq!(report.models.len(), 2);
        assert!(!methods(&fixture).contains(&"auth/status".to_owned()));
    }
}

#[tokio::test]
async fn an_api_key_reaches_the_agent_but_is_redacted_from_the_report() {
    let key = "sk-ant-test-7f4c9d2b-very-distinctive";
    let mut script = script_with_models(ungrouped_models());
    script["initialize"]["agentInfo"]["title"] = json!("$ANTHROPIC_API_KEY");
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::claude());

    let report = runtime
        .check(check_request(
            &fixture,
            Credentials::AnthropicApiKey(ApiKey::new(key)),
        ))
        .await
        .unwrap();

    let lines = fixture.log_lines();
    assert_eq!(lines[0]["env"]["ANTHROPIC_API_KEY"], json!(key));
    assert_eq!(report.agent.title.as_deref(), Some("[redacted]"));
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains(key), "{serialized}");
    assert!(serialized.contains("[redacted]"), "{serialized}");
}

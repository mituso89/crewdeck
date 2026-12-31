#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

mod support;

use crewdeck_acp::{
    AgentProfile, AgentRuntime, AgentSession, BuiltInTools, Error, GitHubTokens, MessageText,
    PermissionDecision, SessionEvent, ShellReportSpec, StopReason,
};
use crewdeck_types::AgentKind;
use serde_json::{Value, json};
use support::{
    FakeFixture, assert_workspace_rules, base_script, close_session, decision_handler,
    take_workspace_rules, update_tool_call,
};

fn one_turn() -> Value {
    json!([{"steps":[],"response":{"stopReason":"end_turn","usage":null}}])
}

fn method_messages(lines: &[Value], method: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|line| line["message"]["method"] == method)
        .map(|line| line["message"].clone())
        .collect()
}

fn methods(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str().map(str::to_owned))
        .collect()
}

fn model_config_options(models: &[&str], current: &str) -> Value {
    let options: Vec<Value> = models
        .iter()
        .map(|model| json!({"value":model,"name":model}))
        .collect();
    json!([{
        "id":"model",
        "name":"Model",
        "category":"model",
        "type":"select",
        "currentValue":current,
        "options":options
    }])
}

fn listed_preferred_model() -> Value {
    model_config_options(&["gpt-5-codex", "gpt-6-luna"], "gpt-5-codex")
}

struct Startup {
    lines: Vec<Value>,
    model: Option<String>,
}

async fn startup_with(
    profile: AgentProfile,
    model: Option<&str>,
    mode: Option<&str>,
    load_id: Option<&str>,
    config_options: Value,
) -> Startup {
    let mut script = base_script(&one_turn());
    script["configOptions"] = config_options;
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(profile);
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.model = model.map(str::to_owned);
    request.mode = mode.map(str::to_owned);
    let started = match load_id {
        Some(session_id) => runtime
            .load_session(request, session_id.to_owned())
            .await
            .unwrap(),
        None => runtime.new_session(request).await.unwrap(),
    };
    close_session(started.session.clone()).await;
    Startup {
        lines: fixture.log_lines(),
        model: started.model,
    }
}

async fn startup_log(
    profile: AgentProfile,
    model: Option<&str>,
    mode: Option<&str>,
    load_id: Option<&str>,
) -> Vec<Value> {
    startup_with(profile, model, mode, load_id, listed_preferred_model())
        .await
        .lines
}

#[tokio::test]
async fn claude_launch_uses_only_the_profile_adapter_arguments() {
    let lines = startup_log(AgentProfile::claude(), None, None, None).await;
    let argv = lines[0]["argv"].as_array().unwrap();
    assert_eq!(argv.len(), 1, "unexpected argv: {argv:?}");
}

#[tokio::test]
async fn claude_new_session_uses_the_default_ask_mode() {
    let lines = startup_log(AgentProfile::claude(), None, None, None).await;
    let modes = method_messages(&lines, "session/set_mode");
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0]["params"]["modeId"], "default");
}

#[tokio::test]
async fn claude_new_session_asks_before_reads_searches_and_shell_commands() {
    let lines = startup_log(AgentProfile::claude(), None, None, None).await;
    let sessions = method_messages(&lines, "session/new");
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0]["params"]["_meta"],
        json!({
            "claudeCode": {
                "options": {
                    "settings": {
                        "permissions": {
                            "ask": ["Bash", "PowerShell", "Read", "Grep", "Glob"]
                        }
                    }
                },
                "emitRawSDKMessages": [
                    {"type": "system", "subtype": "init"},
                    {"type": "assistant"}
                ]
            }
        })
    );
}

#[tokio::test]
async fn claude_sessions_report_the_folder_of_each_shell_command() {
    for (load_id, method) in [(None, "session/new"), (Some("old-session"), "session/load")] {
        let fixture = FakeFixture::new(&base_script(&one_turn()));
        let runtime = fixture.runtime_for(AgentProfile::claude());
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        request.model = None;
        request.shell_report = Some(ShellReportSpec {
            url: "http://127.0.0.1:1/hooks/shell".to_owned(),
            headers: vec![("Authorization".to_owned(), "Bearer key".to_owned())],
        });
        let started = match load_id {
            Some(id) => runtime.load_session(request, id.to_owned()).await.unwrap(),
            None => runtime.new_session(request).await.unwrap(),
        };
        close_session(started.session.clone()).await;
        let sessions = method_messages(&fixture.log_lines(), method);
        assert_eq!(
            sessions[0]["params"]["_meta"]["claudeCode"]["options"]["settings"],
            json!({
                "permissions": {
                    "ask": ["Bash", "PowerShell", "Read", "Grep", "Glob"]
                },
                "hooks": {
                    "PreToolUse": [{
                        "matcher": "Bash",
                        "hooks": [{
                            "type": "http",
                            "url": "http://127.0.0.1:1/hooks/shell",
                            "headers": {"Authorization": "Bearer key"},
                            "timeout": 2,
                            "onFailure": "continue"
                        }]
                    }]
                }
            })
        );
    }
}

#[tokio::test]
async fn claude_loaded_session_asks_before_reads_searches_and_shell_commands() {
    let lines = startup_log(AgentProfile::claude(), None, None, Some("old-session")).await;
    let sessions = method_messages(&lines, "session/load");
    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0]["params"]["_meta"]["claudeCode"]["options"]["settings"]["permissions"]["ask"],
        json!(["Bash", "PowerShell", "Read", "Grep", "Glob"])
    );
}

#[tokio::test]
async fn claude_new_session_omits_model_config_without_a_model() {
    let lines = startup_log(AgentProfile::claude(), None, None, None).await;
    assert!(method_messages(&lines, "session/set_config_option").is_empty());
}

#[tokio::test]
async fn claude_new_session_sets_model_config_after_mode() {
    let lines = startup_log(AgentProfile::claude(), Some("x"), None, None).await;
    let names = methods(&lines);
    let mode_at = names
        .iter()
        .position(|method| method == "session/set_mode")
        .unwrap();
    let config_at = names
        .iter()
        .position(|method| method == "session/set_config_option")
        .unwrap();
    assert!(mode_at < config_at, "{names:?}");
    let config = &method_messages(&lines, "session/set_config_option")[0];
    assert_eq!(config["params"]["configId"], "model");
    assert_eq!(config["params"]["value"], "x");
}

#[tokio::test]
async fn codex_new_session_sets_the_confined_mode_before_model_config() {
    let lines = startup_log(AgentProfile::codex(), None, None, None).await;
    let names = methods(&lines);
    let mode_at = names
        .iter()
        .position(|method| method == "session/set_mode")
        .unwrap();
    let config_at = names
        .iter()
        .position(|method| method == "session/set_config_option")
        .unwrap();
    assert!(mode_at < config_at, "{names:?}");
    assert_eq!(
        method_messages(&lines, "session/set_mode")[0]["params"]["modeId"],
        "permission-profile:crewdeck"
    );
}

#[tokio::test]
async fn codex_loaded_session_sets_the_confined_mode_before_model_config() {
    let lines = startup_log(AgentProfile::codex(), None, None, Some("old-codex")).await;
    let names = methods(&lines);
    let load_at = names
        .iter()
        .position(|method| method == "session/load")
        .unwrap();
    let mode_at = names
        .iter()
        .position(|method| method == "session/set_mode")
        .unwrap();
    let config_at = names
        .iter()
        .position(|method| method == "session/set_config_option")
        .unwrap();
    assert!(load_at < mode_at && mode_at < config_at, "{names:?}");
    assert_eq!(
        method_messages(&lines, "session/set_mode")[0]["params"]["modeId"],
        "permission-profile:crewdeck"
    );
}

#[tokio::test]
async fn codex_sessions_have_a_title_before_the_first_prompt() {
    for load_id in [None, Some("old-codex")] {
        let fixture = FakeFixture::new(&base_script(&one_turn()));
        let runtime = fixture.runtime_for(AgentProfile::codex());
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        request.model = None;
        let started = match load_id {
            Some(session_id) => runtime
                .load_session(request, session_id.to_owned())
                .await
                .unwrap(),
            None => runtime.new_session(request).await.unwrap(),
        };
        started.session.prompt("go".to_owned()).await.unwrap();
        close_session(started.session).await;
        let lines = fixture.log_lines();
        let names = methods(&lines);
        let title_at = names
            .iter()
            .position(|method| method == "session/set_title")
            .unwrap();
        let prompt_at = names
            .iter()
            .position(|method| method == "session/prompt")
            .unwrap();
        assert!(title_at < prompt_at, "{names:?}");
        let params = &method_messages(&lines, "session/set_title")[0]["params"];
        assert_eq!(params["sessionId"], load_id.unwrap_or("fake-session"));
        assert!(!params["title"].as_str().unwrap().trim().is_empty());
    }
}

#[tokio::test]
async fn codex_session_does_not_start_when_its_title_is_refused() {
    let mut script = base_script(&one_turn());
    script["setTitle"] = json!({"error":{"code":-32603,"message":"title refused"}});
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.model = None;
    let error = runtime.new_session(request).await.unwrap_err();
    assert!(
        matches!(&error, Error::Rpc { message, .. } if message.contains("title refused")),
        "{error:?}"
    );
}

#[tokio::test]
async fn codex_caller_mode_equal_to_the_confined_mode_is_accepted() {
    let lines = startup_log(
        AgentProfile::codex(),
        None,
        Some("permission-profile:crewdeck"),
        None,
    )
    .await;
    assert_eq!(
        method_messages(&lines, "session/set_mode")[0]["params"]["modeId"],
        "permission-profile:crewdeck"
    );
}

#[tokio::test]
async fn codex_rejects_a_caller_mode_outside_the_confined_mode_before_spawning() {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.mode = Some("workspace-write".to_owned());
    let error = runtime.new_session(request).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::ModeNotAllowed {
                agent: AgentKind::Codex,
                ref mode,
            } if mode == "workspace-write"
        ),
        "{error}"
    );
    assert!(!fixture.log.exists());
}

#[tokio::test]
async fn codex_start_writes_the_launcher_and_confines_the_environment() {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let temp = fixture.dir.path().join("session-temp");
    let granted = fixture.dir.path().join("refs/heads/crewdeck/work/x");
    request.sandbox = crewdeck_acp::SandboxPaths {
        read: vec![std::path::PathBuf::from("/read-one")],
        write: vec![granted.clone()],
        deny: vec![std::path::PathBuf::from("/deny-one")],
        temp: Some(temp.clone()),
    };
    let started = runtime.new_session(request).await.unwrap();
    close_session(started.session.clone()).await;
    let lines = fixture.log_lines();

    let launcher = fixture.state_dir.join("codex-launch.mjs");
    assert_eq!(
        lines[0]["env"]["CODEX_PATH"].as_str().unwrap(),
        launcher.to_string_lossy()
    );
    assert!(launcher.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&launcher).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    assert!(granted.is_dir());
    assert!(temp.is_dir());
    for name in ["TMPDIR", "TMP", "TEMP"] {
        assert_eq!(
            lines[0]["env"][name].as_str().unwrap(),
            temp.to_string_lossy(),
            "{name}"
        );
    }
    assert_eq!(
        lines[0]["env"]["TMPPREFIX"].as_str().unwrap(),
        temp.join("zsh").to_string_lossy()
    );
    let codex_config: Value =
        serde_json::from_str(lines[0]["env"]["CODEX_CONFIG"].as_str().unwrap()).unwrap();
    let projects = codex_config["projects"].as_object().unwrap();
    let canonical = dunce::canonicalize(&fixture.cwd).unwrap();
    for root in std::iter::once(&fixture.cwd).chain(std::iter::once(&canonical)) {
        assert_eq!(
            projects[&root.to_string_lossy().into_owned()]["trust_level"],
            "untrusted"
        );
    }
    assert_eq!(projects.len(), if canonical == fixture.cwd { 1 } else { 2 });

    let mut plan: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("codex-launch.json")).unwrap(),
    )
    .unwrap();
    assert_workspace_rules(take_workspace_rules(&mut plan["filesystem"]));
    assert_eq!(plan["profile"], "crewdeck");
    assert_eq!(
        plan["args"],
        json!([
            "-c",
            "default_permissions=\"crewdeck\"",
            "-c",
            "approval_policy=\"on-request\"",
            "-c",
            "approvals_reviewer=\"user\"",
            "-c",
            "features.hooks=false",
            "-c",
            "permissions.crewdeck.description=\"crewdeck builder: workspace writes, minimal reads, approvals go to crewdeck\"",
        ])
    );
    assert_eq!(
        plan["filesystem"],
        json!({
            ":minimal": "read",
            "/read-one": "read",
            (granted.to_string_lossy()): "write",
            "/deny-one": "deny",
            (temp.to_string_lossy()): "write",
        })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn codex_refuses_to_start_when_its_temp_folder_is_a_symlink() {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let outside = tempfile::tempdir().unwrap();
    let temp = fixture.dir.path().join("session-temp");
    std::os::unix::fs::symlink(outside.path(), &temp).unwrap();
    request.sandbox.temp = Some(temp);
    assert!(runtime.new_session(request).await.is_err());
    assert!(!fixture.log.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn codex_refuses_to_start_when_its_keep_folder_is_not_a_real_folder() {
    for is_symlink in [true, false] {
        let fixture = FakeFixture::new(&base_script(&one_turn()));
        let runtime = fixture.runtime_for(AgentProfile::codex());
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        let work = fixture.dir.path().join("refs/heads/crewdeck/work");
        let own = work.join("own");
        let other = work.join("other");
        let keep = own.join("keep");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("task"), "other head\n").unwrap();
        if is_symlink {
            std::os::unix::fs::symlink("../other", &keep).unwrap();
        } else {
            std::fs::write(&keep, "a file\n").unwrap();
        }
        request.sandbox.write = vec![own, keep];

        assert!(runtime.new_session(request).await.is_err());

        assert!(!fixture.log.exists());
        assert!(!fixture.state_dir.join("codex-launch.json").exists());
        let names = std::fs::read_dir(&other)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(names, ["task"]);
        assert_eq!(
            std::fs::read_to_string(other.join("task")).unwrap(),
            "other head\n"
        );
    }
}

#[tokio::test]
async fn codex_start_creates_a_missing_keep_folder_and_accepts_it_again() {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let own = fixture.dir.path().join("refs/heads/crewdeck/work/own");
    let keep = own.join("keep");
    for _ in 0..2 {
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        request.sandbox.write = vec![own.clone(), keep.clone()];
        let started = runtime.new_session(request).await.unwrap();
        close_session(started.session.clone()).await;
        assert!(keep.is_dir());
    }
}

#[tokio::test]
async fn codex_new_session_applies_the_preferred_model_when_the_session_lists_it() {
    let lines = startup_log(AgentProfile::codex(), None, None, None).await;
    let config = &method_messages(&lines, "session/set_config_option")[0];
    assert_eq!(config["params"]["configId"], "model");
    assert_eq!(config["params"]["value"], "gpt-6-luna");
}

#[tokio::test]
async fn codex_new_session_reports_the_applied_preferred_model() {
    let startup = startup_with(
        AgentProfile::codex(),
        None,
        None,
        None,
        listed_preferred_model(),
    )
    .await;
    assert_eq!(startup.model.as_deref(), Some("gpt-6-luna"));
}

#[tokio::test]
async fn codex_new_session_keeps_the_adapter_model_when_the_preferred_model_is_missing() {
    let startup = startup_with(
        AgentProfile::codex(),
        None,
        None,
        None,
        model_config_options(&["gpt-5-codex", "o4-mini"], "gpt-5-codex"),
    )
    .await;
    assert!(method_messages(&startup.lines, "session/set_config_option").is_empty());
    assert_eq!(startup.model.as_deref(), Some("gpt-5-codex"));
}

#[tokio::test]
async fn codex_new_session_starts_without_model_config_options() {
    let startup = startup_with(AgentProfile::codex(), None, None, None, Value::Null).await;
    assert!(method_messages(&startup.lines, "session/set_config_option").is_empty());
    assert_eq!(startup.model, None);
}

#[tokio::test]
async fn codex_reapplies_model_after_session_load() {
    let lines = startup_log(AgentProfile::codex(), None, None, Some("old-codex")).await;
    let names = methods(&lines);
    let load_at = names
        .iter()
        .position(|method| method == "session/load")
        .unwrap();
    let config_at = names
        .iter()
        .position(|method| method == "session/set_config_option")
        .unwrap();
    assert!(load_at < config_at, "{names:?}");
    assert!(!names.contains(&"session/resume".to_owned()));
}

#[tokio::test]
async fn codex_reapplied_model_after_session_load_is_the_default_model() {
    let lines = startup_log(AgentProfile::codex(), None, None, Some("old-codex")).await;
    assert_eq!(
        method_messages(&lines, "session/set_config_option")[0]["params"]["value"],
        "gpt-6-luna"
    );
}

#[tokio::test]
async fn codex_session_load_keeps_the_adapter_model_when_the_preferred_model_is_missing() {
    let startup = startup_with(
        AgentProfile::codex(),
        None,
        None,
        Some("old-codex"),
        model_config_options(&["gpt-5-codex"], "gpt-5-codex"),
    )
    .await;
    assert!(method_messages(&startup.lines, "session/set_config_option").is_empty());
    assert_eq!(startup.model.as_deref(), Some("gpt-5-codex"));
}

#[tokio::test]
async fn a_config_model_reports_the_resolved_identity_from_metadata() {
    let config_options = json!([{
        "id":"model",
        "name":"Model",
        "category":"model",
        "type":"select",
        "currentValue":"opus",
        "options":[
            {"value":"primary","name":"Primary","_meta":{"behavesAs":"claude-opus-5"}},
            {"value":"opus","name":"Opus"}
        ]
    }]);
    let startup = startup_with(
        AgentProfile::claude(),
        Some("primary"),
        None,
        None,
        config_options,
    )
    .await;

    assert_eq!(startup.model.as_deref(), Some("claude-opus-5"));
    let selected = method_messages(&startup.lines, "session/set_config_option");
    assert_eq!(selected[0]["params"]["value"], "primary");
}

#[tokio::test]
async fn a_launch_model_reports_the_resolved_identity_from_metadata() {
    let config_options = json!([{
        "id":"model",
        "name":"Model",
        "category":"model",
        "type":"select",
        "currentValue":"primary",
        "options":[
            {"value":"primary","name":"Primary","_meta":{"behavesAs":"swe-2"}},
            {"value":"swe-2","name":"SWE-2"}
        ]
    }]);
    let startup = startup_with(
        AgentProfile::devin(),
        Some("primary"),
        None,
        None,
        config_options,
    )
    .await;

    assert_eq!(startup.model.as_deref(), Some("swe-2"));
}

#[tokio::test]
async fn devin_reports_the_session_model_when_the_launch_model_is_an_alias() {
    let mut script = base_script(&one_turn());
    script["configOptions"] = model_config_options(&["swe-2-high"], "swe-2-high");
    script["modelAliases"] = json!({"swe-2":"swe-2-high"});
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::devin());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.model = Some("swe-2".to_owned());

    let started = runtime.new_session(request).await.unwrap();

    assert_eq!(started.model.as_deref(), Some("swe-2-high"));
    close_session(started.session.clone()).await;
    let lines = fixture.log_lines();
    let argv = lines[0]["argv"].as_array().unwrap();
    let position = argv.iter().position(|arg| arg == "--model").unwrap();
    assert_eq!(argv[position + 1], "swe-2");
}

#[tokio::test]
async fn devin_does_not_report_a_launch_alias_as_the_session_model() {
    let startup = startup_with(
        AgentProfile::devin(),
        Some("swe-2"),
        None,
        None,
        Value::Null,
    )
    .await;

    assert_eq!(startup.model, None);
    let argv = startup.lines[0]["argv"].as_array().unwrap();
    let position = argv.iter().position(|arg| arg == "--model").unwrap();
    assert_eq!(argv[position + 1], "swe-2");
}

#[tokio::test]
async fn devin_session_load_sends_no_model_config_option() {
    let lines = startup_log(AgentProfile::devin(), None, None, Some("old-devin")).await;
    assert!(method_messages(&lines, "session/set_config_option").is_empty());
}

fn profile_permission_script(profile: &AgentProfile, response: &Value) -> Value {
    let options = match profile.agent {
        AgentKind::Claude => json!([
            {"optionId":"allow-once","name":"Allow","kind":"allow_once"},
            {"optionId":"allow-with-updates","name":"Always allow","kind":"allow_always"},
            {"optionId":"reject","name":"Reject","kind":"reject_once"}
        ]),
        AgentKind::Codex => json!([
            {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
            {"optionId":"accept_execpolicy_amendment","name":"Accept policy","kind":"allow_always"},
            {"optionId":"cancel","name":"Cancel","kind":"reject_once"}
        ]),
        AgentKind::Devin => json!([
            {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
            {"optionId":"switch_bypass","name":"Bypass","kind":"allow_always"},
            {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
        ]),
    };
    base_script(&json!([
        {
            "steps": [
                {"type":"update","update":update_tool_call("call-1")},
                {"type":"permission","toolCall":{"toolCallId":"call-1"},"options":options}
            ],
            "response": response
        }
    ]))
}

fn selected_option(log: &[Value]) -> Option<String> {
    log.iter()
        .find(|line| line["type"] == "permissionOutcome")
        .and_then(|line| line["outcome"]["optionId"].as_str().map(str::to_owned))
}

async fn permission_choice(
    profile: AgentProfile,
    decision: PermissionDecision,
    response: Value,
) -> (Vec<Value>, StopReason) {
    let fixture = FakeFixture::new(&profile_permission_script(&profile, &response));
    let runtime = fixture.runtime_for(profile);
    let started = runtime
        .new_session(fixture.start_request(decision_handler(decision)))
        .await
        .unwrap();
    let outcome = started.session.prompt("run it".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;
    (fixture.log_lines(), outcome.stop_reason)
}

async fn forbidden_permission_outcome(profile: AgentProfile, options: Value) -> Value {
    let mut script =
        profile_permission_script(&profile, &json!({"stopReason":"end_turn","usage":null}));
    script["turns"][0]["steps"][1]["options"] = options;
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(profile);
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    started.session.prompt("run it".to_owned()).await.unwrap();
    close_session(started.session.clone()).await;
    fixture
        .log_lines()
        .into_iter()
        .find(|line| line["type"] == "permissionOutcome")
        .unwrap()["outcome"]
        .clone()
}

#[tokio::test]
async fn claude_allow_once_selects_the_claude_allow_option() {
    let (log, _) = permission_choice(
        AgentProfile::claude(),
        PermissionDecision::AllowOnce,
        json!({"stopReason":"end_turn","usage":null}),
    )
    .await;
    assert_eq!(selected_option(&log).as_deref(), Some("allow-once"));
}

#[tokio::test]
async fn claude_reject_once_selects_the_claude_reject_option() {
    let (log, _) = permission_choice(
        AgentProfile::claude(),
        PermissionDecision::RejectOnce,
        json!({"stopReason":"end_turn","usage":null}),
    )
    .await;
    assert_eq!(selected_option(&log).as_deref(), Some("reject"));
}

#[tokio::test]
async fn claude_allow_once_leaves_plan_mode_with_manual_edit_approval() {
    let outcome = forbidden_permission_outcome(
        AgentProfile::claude(),
        json!([
            {"optionId":"exit-plan-auto","name":"Yes, and use auto mode","kind":"allow_always"},
            {"optionId":"exit-plan-bypass","name":"Yes, and bypass permissions","kind":"allow_always"},
            {"optionId":"exit-plan-default","name":"Yes, manually approve edits","kind":"allow_once"},
            {"optionId":"reject","name":"No, keep planning","kind":"reject_once"}
        ]),
    )
    .await;
    assert_eq!(outcome["outcome"], "selected");
    assert_eq!(outcome["optionId"], "exit-plan-default");
}

#[tokio::test]
async fn claude_allow_once_never_selects_an_elevated_plan_exit() {
    let outcome = forbidden_permission_outcome(
        AgentProfile::claude(),
        json!([
            {"optionId":"exit-plan-auto","name":"Yes, and use auto mode","kind":"allow_once"},
            {"optionId":"exit-plan-bypass","name":"Yes, and bypass permissions","kind":"allow_once"},
            {"optionId":"exit-plan-accept-edits","name":"Yes, auto-accept edits","kind":"allow_once"},
            {"optionId":"reject","name":"No, keep planning","kind":"reject_once"}
        ]),
    )
    .await;
    assert_eq!(outcome["outcome"], "cancelled");
    assert!(outcome["optionId"].is_null());
}

#[tokio::test]
async fn codex_allow_once_selects_the_codex_allow_option() {
    let (log, _) = permission_choice(
        AgentProfile::codex(),
        PermissionDecision::AllowOnce,
        json!({"stopReason":"end_turn","usage":null}),
    )
    .await;
    assert_eq!(selected_option(&log).as_deref(), Some("allow_once"));
}

#[tokio::test]
async fn codex_reject_once_selects_cancel_and_can_cancel_the_turn() {
    let (log, stop) = permission_choice(
        AgentProfile::codex(),
        PermissionDecision::RejectOnce,
        json!({"stopReason":"cancelled","usage":null}),
    )
    .await;
    assert_eq!(selected_option(&log).as_deref(), Some("cancel"));
    assert_eq!(stop, StopReason::Cancelled);
}

#[tokio::test]
async fn codex_allow_once_never_selects_the_execpolicy_amendment() {
    let outcome = forbidden_permission_outcome(
        AgentProfile::codex(),
        json!([
            {"optionId":"accept_execpolicy_amendment","name":"Accept policy","kind":"allow_always"},
            {"optionId":"cancel","name":"Cancel","kind":"reject_once"}
        ]),
    )
    .await;
    assert_eq!(outcome["outcome"], "cancelled");
    assert!(outcome["optionId"].is_null());
}

#[tokio::test]
async fn codex_session_new_sign_in_error_is_typed_as_codex() {
    let mut script = base_script(&json!([]));
    script["initialize"]["authMethods"] = json!([
        {"id":"api-key","name":"API key","description":null},
        {"id":"chat-gpt","name":"ChatGPT","description":null}
    ]);
    script["sessionNew"] = json!({"error":{"code":-32000,"message":"Authentication required"}});
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let error = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            Error::SignInRequired {
                agent: AgentKind::Codex,
                ref auth_methods,
                ..
            } if auth_methods.iter().map(|method| method.id.as_str()).collect::<Vec<_>>() == ["api-key", "chat-gpt"]
        ),
        "{error}"
    );
}

async fn claude_sign_in_script() -> FakeFixture {
    let mut script = base_script(&json!([
        {"steps":[],"error":{"code":-32000,"message":"Authentication required"}},
        {"steps":[],"error":{"code":-32000,"message":"Authentication required"}}
    ]));
    script["initialize"]["authMethods"] = json!([]);
    FakeFixture::new(&script)
}

#[tokio::test]
async fn claude_first_prompt_sign_in_error_is_typed_as_claude() {
    let fixture = claude_sign_in_script().await;
    let runtime = fixture.runtime_for(AgentProfile::claude());
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let error = started.session.prompt("one".to_owned()).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::SignInRequired {
                agent: AgentKind::Claude,
                ref auth_methods,
                ..
            } if auth_methods.is_empty()
        ),
        "{error}"
    );
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn later_claude_sign_in_errors_remain_rpc_errors() {
    let fixture = claude_sign_in_script().await;
    let runtime = fixture.runtime_for(AgentProfile::claude());
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    started.session.prompt("one".to_owned()).await.unwrap_err();
    let error = started.session.prompt("two".to_owned()).await.unwrap_err();
    assert!(matches!(error, Error::Rpc { code: -32000, .. }), "{error}");
    close_session(started.session.clone()).await;
}

#[tokio::test]
async fn devin_first_prompt_sign_in_error_is_typed_as_devin() {
    let fixture = FakeFixture::new(&base_script(&json!([
        {"steps":[],"error":{"code":-32000,"message":"Authentication required"}}
    ])));
    let runtime = fixture.runtime();
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    let error = started.session.prompt("one".to_owned()).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::SignInRequired {
                agent: AgentKind::Devin,
                ..
            }
        ),
        "{error}"
    );
    close_session(started.session.clone()).await;
}

fn start_env(lines: &[Value], name: &str) -> Option<String> {
    lines[0]["env"][name].as_str().map(str::to_owned)
}

#[tokio::test]
async fn claude_agent_login_blanks_stray_anthropic_environment_variables() {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let runtime = fixture
        .runtime_for(AgentProfile::claude())
        .env("ANTHROPIC_API_KEY", "stray");
    let request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let started = runtime.new_session(request).await.unwrap();
    close_session(started.session.clone()).await;
    let lines = fixture.log_lines();
    assert_eq!(start_env(&lines, "ANTHROPIC_API_KEY").as_deref(), Some(""));
    assert_eq!(
        start_env(&lines, "ANTHROPIC_AUTH_TOKEN").as_deref(),
        Some("")
    );
}

#[tokio::test]
async fn github_tokens_reach_an_agent_only_when_they_are_not_withheld() {
    for profile in [
        AgentProfile::devin(),
        AgentProfile::claude(),
        AgentProfile::codex(),
    ] {
        for (tokens, expected) in [
            (GitHubTokens::Inherited, "stray"),
            (GitHubTokens::Withheld, ""),
        ] {
            let fixture = FakeFixture::new(&base_script(&one_turn()));
            let mut runtime = fixture.runtime_for(profile.clone());
            for name in CODE_HOST_TOKENS {
                runtime = runtime.env(name, "stray");
            }
            let mut request =
                fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
            request.github_tokens = tokens;
            let started = runtime.new_session(request).await.unwrap();
            close_session(started.session.clone()).await;
            let lines = fixture.log_lines();
            for name in CODE_HOST_TOKENS {
                assert_eq!(start_env(&lines, name).as_deref(), Some(expected), "{name}");
            }
        }
    }
}

const CODE_HOST_TOKENS: [&str; 9] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "GITLAB_ACCESS_TOKEN",
    "OAUTH_TOKEN",
    "AZURE_DEVOPS_EXT_PAT",
    "SYSTEM_ACCESSTOKEN",
];

struct ToolStartup {
    lines: Vec<Value>,
    devin_config: Option<Value>,
}

async fn start_with_tools(profile: AgentProfile, tools: BuiltInTools) -> ToolStartup {
    let fixture = FakeFixture::new(&base_script(&one_turn()));
    let make_request = || {
        let mut request = fixture.start_request(decision_handler(PermissionDecision::RejectOnce));
        request.built_in_tools = tools;
        request
    };
    let runtime = fixture.runtime_for(profile.clone());
    let started = runtime.new_session(make_request()).await.unwrap();
    close_session(started.session.clone()).await;
    let runtime = fixture.runtime_for(profile);
    let loaded = runtime
        .load_session(make_request(), "fake-session".to_owned())
        .await
        .unwrap();
    close_session(loaded.session.clone()).await;
    let devin_config = std::fs::read_to_string(fixture.state_dir.join("devin-config.json"))
        .ok()
        .map(|text| serde_json::from_str(&text).unwrap());
    ToolStartup {
        lines: fixture.log_lines(),
        devin_config,
    }
}

fn session_metas(lines: &[Value]) -> Vec<Value> {
    ["session/new", "session/load"]
        .into_iter()
        .map(|method| {
            let messages = method_messages(lines, method);
            assert_eq!(messages.len(), 1, "{method}");
            messages[0]["params"]["_meta"].clone()
        })
        .collect()
}

fn denied_rules(config: &Value) -> Vec<String> {
    config["permissions"]["deny"]
        .as_array()
        .map(|rules| {
            rules
                .iter()
                .filter_map(|rule| rule.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn devin_with_built_in_tools_off_writes_a_config_that_denies_every_built_in_tool() {
    let startup = start_with_tools(AgentProfile::devin(), BuiltInTools::Disabled).await;
    let config = startup.devin_config.unwrap();
    let denied = denied_rules(&config);
    for tool in [
        "read",
        "grep",
        "glob",
        "write",
        "edit",
        "exec",
        "fetch",
        "web_search",
    ] {
        assert!(denied.iter().any(|rule| rule == tool), "{config}");
    }
    assert!(config["permissions"]["ask"].is_null(), "{config}");
    assert!(config["permissions"]["allow"].is_null(), "{config}");
    for meta in session_metas(&startup.lines) {
        assert!(meta.is_null(), "{meta}");
    }
}

#[tokio::test]
async fn devin_with_built_in_tools_on_asks_before_edits_and_denies_nothing() {
    let startup = start_with_tools(AgentProfile::devin(), BuiltInTools::Enabled).await;
    let config = startup.devin_config.unwrap();
    assert!(denied_rules(&config).is_empty(), "{config}");
    assert!(config["permissions"]["ask"].is_array(), "{config}");
}

#[tokio::test]
async fn codex_refuses_limited_tools_before_spawning() {
    for (tools, review_only) in [
        (BuiltInTools::Disabled, false),
        (BuiltInTools::Enabled, true),
    ] {
        let fixture = FakeFixture::new(&base_script(&one_turn()));
        let runtime = fixture.runtime_for(AgentProfile::codex());
        let mut request = fixture.start_request(decision_handler(PermissionDecision::RejectOnce));
        request.built_in_tools = tools;
        request.review_only = review_only;
        let error = runtime.new_session(request).await.unwrap_err();
        assert!(
            matches!(
                error,
                Error::BuiltInToolsUnsupported {
                    agent: AgentKind::Codex
                }
            ),
            "{error}"
        );
        assert!(!fixture.log.exists());
    }
}

fn message_chunk(text: &str) -> Value {
    json!({"type":"update","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}})
}

fn message_chunk_with_id(text: &str, message_id: &str) -> Value {
    json!({"type":"update","update":{"sessionUpdate":"agent_message_chunk","messageId":message_id,"content":{"type":"text","text":text}}})
}

fn thought_chunk_with_id(text: &str, message_id: &str) -> Value {
    json!({"type":"update","update":{"sessionUpdate":"agent_thought_chunk","messageId":message_id,"content":{"type":"text","text":text}}})
}

fn user_chunk_with_id(text: &str, message_id: &str) -> Value {
    json!({"type":"update","update":{"sessionUpdate":"user_message_chunk","messageId":message_id,"content":{"type":"text","text":text}}})
}

async fn streamed_events(steps: Value) -> Vec<SessionEvent> {
    let script = base_script(&json!([{
        "steps": steps,
        "response": {"stopReason":"end_turn","usage":null}
    }]));
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::claude());
    let request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let mut started = runtime.new_session(request).await.unwrap();
    started.session.prompt("stream".to_owned()).await.unwrap();
    let mut events = Vec::new();
    while let Ok(event) = started.events.try_recv() {
        events.push(event);
    }
    close_session(started.session.clone()).await;
    events
}

fn message_text(events: &[SessionEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::AgentMessageChunk { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn message_chunks_are_delivered_in_order() {
    let events = streamed_events(json!([message_chunk("alpha"), message_chunk("beta")])).await;
    assert_eq!(message_text(&events), "alphabeta");
}

#[tokio::test]
async fn a_tool_call_event_does_not_reorder_message_chunks() {
    let events = streamed_events(json!([
        message_chunk("alpha"),
        {"type":"update","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"Read","kind":"read","status":"completed"}},
        message_chunk("beta")
    ]))
    .await;
    assert_eq!(message_text(&events), "alphabeta");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolCall(_)))
    );
}

#[tokio::test]
async fn message_ids_are_kept_in_every_text_stream() {
    let events = streamed_events(json!([
        message_chunk_with_id("hello", "m1"),
        thought_chunk_with_id("thinking", "t1"),
        user_chunk_with_id("question", "u1")
    ]))
    .await;
    let ids = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::AgentMessageChunk { message_id, .. }
            | SessionEvent::AgentThoughtChunk { message_id, .. }
            | SessionEvent::UserMessageChunk { message_id, .. } => Some(message_id.as_deref()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, vec![Some("m1"), Some("t1"), Some("u1")]);
}

#[tokio::test]
async fn a_tool_separates_identified_text_from_unidentified_text() {
    let events = streamed_events(json!([
        message_chunk_with_id("first part", "m1"),
        {"type":"update","update":update_tool_call("call-1")},
        message_chunk("second part")
    ]))
    .await;
    let mut reply = MessageText::default();
    for event in &events {
        reply.push_event(event);
    }
    assert_eq!(reply.as_str(), "first part\n\nsecond part");
}

#[tokio::test]
async fn a_tool_does_not_split_text_that_keeps_its_message_id() {
    let events = streamed_events(json!([
        message_chunk_with_id("I will check ", "m1"),
        {"type":"update","update":update_tool_call("call-1")},
        message_chunk_with_id("now", "m1")
    ]))
    .await;
    let mut reply = MessageText::default();
    for event in &events {
        reply.push_event(event);
    }
    assert_eq!(reply.as_str(), "I will check now");
}

#[tokio::test]
async fn a_load_replay_message_is_delivered_when_the_load_returns() {
    let mut script = base_script(&one_turn());
    script["sessionLoad"] = json!({"updates":[
        {"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"all tests pass"}}
    ]});
    let fixture = FakeFixture::new(&script);
    let runtime = fixture.runtime_for(AgentProfile::claude());
    let request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let mut started = runtime
        .load_session(request, "old-claude".to_owned())
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Ok(event) = started.events.try_recv() {
        events.push(event);
    }
    close_session(started.session.clone()).await;
    assert_eq!(message_text(&events), "all tests pass");
}

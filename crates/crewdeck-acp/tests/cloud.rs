mod support;

use std::time::Duration;

use crewdeck_acp::{AgentProfile, AgentRuntime, Error, PermissionDecision, Placement};
use serde_json::{Value, json};
use support::{FakeFixture, close_session, decision_handler};

fn cloud_script(config_options: &Value, extra: &Value) -> Value {
    let mut script = json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":"fake-cloud-session"},
        "configOptions": config_options.clone(),
        "turns": [
            {"steps":[],"response":{"stopReason":"end_turn","usage":null}}
        ]
    });
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            script[key] = value.clone();
        }
    }
    script
}

fn cloud_options(repo: &str) -> Value {
    json!([
        {"id":"repos","name":"Repositories","type":"select","currentValue":"","options":[{"value":repo,"name":repo}]},
        {"id":"devin_version","name":"Devin version","type":"select","currentValue":"devin-2-5","options":[{"value":"devin-2-5","name":"devin-2-5"}]}
    ])
}

fn cloud_placement(repo: &str) -> Placement {
    Placement::Cloud {
        repo: repo.to_owned(),
    }
}

#[tokio::test]
async fn cloud_launch_uses_acp_cloud_without_config_or_model_flags() {
    let fixture = FakeFixture::new(&cloud_script(&cloud_options("owner/repo"), &json!({})));
    let runtime = fixture.runtime();
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    request.mcp_servers = vec![crewdeck_acp::McpServerSpec {
        name: "crewdeck".to_owned(),
        url: "http://127.0.0.1:1/mcp".to_owned(),
        headers: Vec::new(),
    }];
    let started = runtime.new_session(request).await.unwrap();
    assert_eq!(started.model, None, "a Devin version is not a model id");
    close_session(started.session.clone()).await;

    let lines = fixture.log_lines();
    let argv: Vec<&str> = lines[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part.as_str().unwrap())
        .collect();
    assert!(
        !argv.contains(&"--config"),
        "cloud launch must not pass --config: {argv:?}"
    );
    assert!(
        !argv.contains(&"--model"),
        "cloud launch must not pass --model: {argv:?}"
    );
    assert!(
        !argv.contains(&"--permission-mode"),
        "cloud launch must not pass --permission-mode: {argv:?}"
    );
    let tail = &argv[argv.len() - 2..];
    assert_eq!(tail, ["acp", "--cloud"], "argv tail: {argv:?}");

    let repos_set = lines.iter().any(|line| {
        line["type"] == "received"
            && line["message"]["method"] == "session/set_config_option"
            && line["message"]["params"]["configId"] == "repos"
            && line["message"]["params"]["value"] == "owner/repo"
    });
    assert!(repos_set, "repos config option was not set: {lines:?}");

    let new_session = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == "session/new");
    let servers = new_session.expect("session/new")["message"]["params"]["mcpServers"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    assert_eq!(servers, 0, "cloud sessions must not get MCP servers");
}

#[tokio::test]
async fn cloud_rejects_a_repo_the_organization_does_not_offer() {
    let fixture = FakeFixture::new(&cloud_script(
        &cloud_options("owner/connected"),
        &json!({"rejectUnlistedConfigValues": true}),
    ));
    let runtime = fixture.runtime();
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/stranger");
    let error = runtime.new_session(request).await.unwrap_err();
    let message = error.to_string();
    match error {
        Error::CloudRepoNotConnected { repo } => {
            assert_eq!(repo, "owner/stranger");
        }
        other => panic!("expected CloudRepoNotConnected, got {other}"),
    }
    assert!(
        message.contains("is not connected to your Devin organization"),
        "{message}"
    );
}

#[tokio::test]
async fn cloud_is_only_valid_for_the_devin_profile() {
    for profile in [AgentProfile::claude(), AgentProfile::codex()] {
        let fixture = FakeFixture::new(&cloud_script(&cloud_options("owner/repo"), &json!({})));
        let runtime = fixture.runtime_for(profile);
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        request.placement = cloud_placement("owner/repo");
        let error = runtime.new_session(request).await.unwrap_err();
        assert!(
            matches!(error, Error::CloudUnsupported { .. }),
            "expected CloudUnsupported, got {error}"
        );
    }
}

#[tokio::test]
async fn a_model_the_cloud_reports_is_used() {
    let mut options = cloud_options("owner/repo");
    options.as_array_mut().unwrap().push(json!(
        {"id":"model","name":"Model","type":"select","currentValue":"swe-2","options":[{"value":"swe-2","name":"swe-2"}]}
    ));
    let fixture = FakeFixture::new(&cloud_script(&options, &json!({})));
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    let started = fixture.runtime().new_session(request).await.unwrap();
    assert_eq!(started.model.as_deref(), Some("swe-2"));
    close_session(started.session.clone()).await;
}

fn closed_sessions(fixture: &FakeFixture) -> usize {
    fixture
        .log_lines()
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/close")
        .count()
}

#[tokio::test]
async fn a_refused_repo_names_the_repo_and_closes_the_cloud_session() {
    let fixture = FakeFixture::new(&cloud_script(
        &cloud_options("owner/repo"),
        &json!({"setConfigOption":{"error":{"code":-32602,"message":"unknown repository"}}}),
    ));
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    let message = fixture
        .runtime()
        .new_session(request)
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("owner/repo"), "{message}");
    assert!(message.contains("not connected"), "{message}");
    assert!(message.contains("unknown repository"), "{message}");
    assert_eq!(closed_sessions(&fixture), 1);
}

fn exits_at_initialize(stderr: &str) -> FakeFixture {
    let mut script = cloud_script(&cloud_options("owner/repo"), &json!({}));
    script["initialize"]["stderr"] = json!(stderr);
    script["initialize"]["exit"] = json!(true);
    FakeFixture::new(&script)
}

#[tokio::test]
async fn a_signed_out_devin_that_exits_at_startup_asks_for_sign_in() {
    let fixture = exits_at_initialize(
        "2026-12-22T03:42:14.127159Z  INFO chisel: CLI init complete; dispatching command\n\
         Error: Not logged in. Please run `auth login` first.\n\
         2026-12-22T03:42:14.127444Z  INFO chisel_otel::traces: close time.busy=14.8ms",
    );
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    let error = fixture.runtime().new_session(request).await.unwrap_err();
    assert!(
        matches!(error, Error::SignInRequired { .. }),
        "expected SignInRequired, got {error}"
    );
    let message = error.to_string();
    assert!(message.contains("devin auth login"), "{message}");
}

#[tokio::test]
async fn another_startup_exit_is_not_reported_as_a_sign_in_problem() {
    let fixture = exits_at_initialize("Error: the cloud service is unavailable");
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    let error = fixture.runtime().new_session(request).await.unwrap_err();
    assert!(
        matches!(error, Error::Spawn(_)),
        "expected Spawn, got {error}"
    );
}

#[tokio::test]
async fn a_refused_mode_closes_the_cloud_session() {
    let fixture = FakeFixture::new(&cloud_script(
        &cloud_options("owner/repo"),
        &json!({"setMode":{"error":{"code":-32602,"message":"unknown mode"}}}),
    ));
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    request.mode = Some("strange".to_owned());
    let error = fixture.runtime().new_session(request).await.unwrap_err();
    assert!(matches!(error, Error::Rpc { .. }), "{error}");
    assert_eq!(closed_sessions(&fixture), 1);
}

#[tokio::test]
async fn cloud_load_does_not_resend_the_repos_option() {
    let fixture = FakeFixture::new(&cloud_script(&cloud_options("owner/repo"), &json!({})));
    let runtime = fixture.runtime();
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    let started = runtime
        .load_session(request, "fake-cloud-session".to_owned())
        .await
        .unwrap();
    assert_eq!(started.model, None, "a Devin version is not a model id");
    close_session(started.session.clone()).await;

    let lines = fixture.log_lines();
    let repos_sets = lines
        .iter()
        .filter(|line| {
            line["type"] == "received"
                && line["message"]["method"] == "session/set_config_option"
                && line["message"]["params"]["configId"] == "repos"
        })
        .count();
    assert_eq!(
        repos_sets, 0,
        "session/load must not resend repos: {lines:?}"
    );
}

#[tokio::test]
async fn unanswered_cloud_setup_times_out_and_closes_the_session() {
    for step in ["setMode", "setConfigOption"] {
        let fixture = FakeFixture::new(&cloud_script(
            &cloud_options("owner/repo"),
            &json!({step:{"unanswered":true}}),
        ));
        let runtime = fixture.runtime().startup_timeout(Duration::from_secs(3));
        let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
        request.placement = cloud_placement("owner/repo");
        request.mode = Some("ask".to_owned());
        let error = tokio::time::timeout(Duration::from_secs(20), runtime.new_session(request))
            .await
            .expect("setup must not wait forever")
            .unwrap_err();
        assert!(matches!(error, Error::StartupTimeout), "{step}: {error}");
        assert_eq!(closed_sessions(&fixture), 1, "{step}");
    }
}

#[tokio::test]
async fn a_reload_that_times_out_leaves_the_running_cloud_session_open() {
    let fixture = FakeFixture::new(&cloud_script(
        &cloud_options("owner/repo"),
        &json!({"setMode":{"unanswered":true}}),
    ));
    let runtime = fixture.runtime().startup_timeout(Duration::from_secs(3));
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.placement = cloud_placement("owner/repo");
    request.mode = Some("ask".to_owned());
    let error = tokio::time::timeout(
        Duration::from_secs(20),
        runtime.load_session(request, "running-cloud-session".to_owned()),
    )
    .await
    .expect("setup must not wait forever")
    .unwrap_err();
    assert!(matches!(error, Error::StartupTimeout), "{error}");
    assert_eq!(closed_sessions(&fixture), 0);
}

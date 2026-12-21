#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::path::PathBuf;

use crewdeck_acp::{AgentProfile, AgentRuntime, PermissionDecision, SandboxPaths};
use serde_json::{Value, json};
use support::{FakeFixture, base_script, close_session, decision_handler};

fn node_binary() -> PathBuf {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    for dir in std::env::split_paths(&std::env::var("PATH").unwrap_or_default()) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("node is not on PATH");
}

fn fake_npx_install() -> tempfile::TempDir {
    let fake = tempfile::tempdir().unwrap();
    let dist = fake
        .path()
        .join("node_modules/@agentclientprotocol/codex-acp/dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.js"), "// adapter entry\n").unwrap();
    let bin = fake.path().join("node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dist.join("index.js"), bin.join("codex-acp")).unwrap();
    #[cfg(windows)]
    std::fs::write(bin.join("codex-acp.cmd"), "@echo off\r\n").unwrap();
    let codex_bin = fake.path().join("node_modules/@openai/codex/bin");
    std::fs::create_dir_all(&codex_bin).unwrap();
    std::fs::write(
        fake.path().join("node_modules/@openai/codex/package.json"),
        r#"{"name":"@openai/codex","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        codex_bin.join("codex.js"),
        "import fs from \"node:fs\";\nfs.writeFileSync(process.env.FAKE_CODEX_ARGS, JSON.stringify(process.argv.slice(2)));\nprocess.exit(7);\n",
    )
    .unwrap();
    fake
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

fn table(entries: &serde_json::Map<String, Value>) -> String {
    let parts = entries
        .iter()
        .map(|(key, value)| match value {
            Value::Object(nested) => format!("{}={}", quote(key), table(nested)),
            Value::String(text) => format!("{}={}", quote(key), quote(text)),
            other => panic!("unexpected filesystem value: {other}"),
        })
        .collect::<Vec<_>>();
    format!("{{{}}}", parts.join(","))
}

#[tokio::test]
async fn launcher_passes_the_confined_profile_to_the_bundled_codex() {
    let fixture = FakeFixture::new(&base_script(
        &json!([{"steps":[],"response":{"stopReason":"end_turn","usage":null}}]),
    ));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    request.sandbox = SandboxPaths {
        read: vec![PathBuf::from("/read\"quote")],
        write: vec![PathBuf::from("/write-one")],
        deny: vec![PathBuf::from("/deny\\backslash")],
    };
    let started = runtime.new_session(request).await.unwrap();
    close_session(started.session.clone()).await;

    let fake = fake_npx_install();
    let launcher = fixture.state_dir.join("codex-launch.mjs");
    let captured = fixture.dir.path().join("argv.json");
    let path = format!(
        "{}{}{}",
        fake.path().join("node_modules/.bin").display(),
        if cfg!(windows) { ";" } else { ":" },
        std::env::var("PATH").unwrap_or_default()
    );
    let output = std::process::Command::new(node_binary())
        .arg(&launcher)
        .arg("app-server")
        .env("PATH", &path)
        .env("FAKE_CODEX_ARGS", &captured)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(7),
        "launcher exited {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );

    let argv: Vec<String> =
        serde_json::from_str(&std::fs::read_to_string(&captured).unwrap()).unwrap();
    let plan: Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.state_dir.join("codex-launch.json")).unwrap(),
    )
    .unwrap();
    let plan_filesystem = plan["filesystem"].as_object().unwrap();
    let scope = fake
        .path()
        .join("node_modules/@openai")
        .canonicalize()
        .unwrap();
    let mut filesystem = serde_json::Map::new();
    filesystem.insert(
        scope.to_string_lossy().into_owned(),
        Value::String("read".to_owned()),
    );
    for (key, value) in plan_filesystem {
        filesystem.insert(key.clone(), value.clone());
    }
    let filesystem_toml = table(&filesystem);
    let expected = vec![
        "app-server".to_owned(),
        "-c".to_owned(),
        "default_permissions=\"crewdeck\"".to_owned(),
        "-c".to_owned(),
        "approval_policy=\"on-request\"".to_owned(),
        "-c".to_owned(),
        "approvals_reviewer=\"user\"".to_owned(),
        "-c".to_owned(),
        "features.hooks=false".to_owned(),
        "-c".to_owned(),
        "permissions.crewdeck.description=\"crewdeck builder: workspace writes, minimal reads, approvals go to crewdeck\"".to_owned(),
        "-c".to_owned(),
        format!("permissions.crewdeck.filesystem={filesystem_toml}"),
    ];
    assert_eq!(argv, expected);
    assert!(
        filesystem_toml.contains("/read\\\"quote"),
        "{filesystem_toml}"
    );
}

#[tokio::test]
async fn launcher_without_the_adapter_on_path_exits_127_and_names_the_problem() {
    let fixture = FakeFixture::new(&base_script(
        &json!([{"steps":[],"response":{"stopReason":"end_turn","usage":null}}]),
    ));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let started = runtime
        .new_session(fixture.start_request(decision_handler(PermissionDecision::AllowOnce)))
        .await
        .unwrap();
    close_session(started.session.clone()).await;

    let empty = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(node_binary())
        .arg(fixture.state_dir.join("codex-launch.mjs"))
        .arg("app-server")
        .env("PATH", empty.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("codex-acp is not on PATH"),
        "unexpected stderr: {stderr}"
    );
}

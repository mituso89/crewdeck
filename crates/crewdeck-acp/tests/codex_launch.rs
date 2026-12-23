#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::path::{Path, PathBuf};

use crewdeck_acp::{AgentProfile, AgentRuntime, PermissionDecision, SandboxPaths};
use serde_json::json;
use support::{
    FakeFixture, assert_workspace_rules, base_script, close_session, decision_handler,
    take_workspace_rules,
};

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

fn node_real_path(path: &Path) -> String {
    let output = std::process::Command::new(node_binary())
        .args(["-p", "fs.realpathSync(process.argv[1])"])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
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

#[tokio::test]
async fn launcher_passes_the_confined_profile_to_the_bundled_codex() {
    let fixture = FakeFixture::new(&base_script(
        &json!([{"steps":[],"response":{"stopReason":"end_turn","usage":null}}]),
    ));
    let runtime = fixture.runtime_for(AgentProfile::codex());
    let mut request = fixture.start_request(decision_handler(PermissionDecision::AllowOnce));
    let granted = fixture.dir.path().join("write-one");
    request.sandbox = SandboxPaths {
        read: vec![PathBuf::from("/read\"quote")],
        write: vec![granted.clone()],
        deny: vec![PathBuf::from("/deny\\backslash")],
        temp: None,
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
    let (filesystem_arg, fixed_args) = argv.split_last().unwrap();
    assert_eq!(
        fixed_args,
        [
            "app-server",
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
            "-c",
        ]
    );
    let scope = node_real_path(&fake.path().join("node_modules/@openai"));
    let parsed: toml::Table = toml::from_str(filesystem_arg).unwrap();
    let mut parsed = serde_json::to_value(parsed).unwrap();
    assert_workspace_rules(take_workspace_rules(
        &mut parsed["permissions"]["crewdeck"]["filesystem"],
    ));
    assert_eq!(
        parsed,
        json!({
            "permissions": {
                "crewdeck": {
                    "filesystem": {
                        (scope): "read",
                        ":minimal": "read",
                        "/read\"quote": "read",
                        (granted.to_string_lossy()): "write",
                        "/deny\\backslash": "deny",
                    },
                },
            },
        })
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

#![expect(
    dead_code,
    reason = "each test crate uses a different subset of these shared helpers"
)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crewdeck_acp::{
    AcpRuntime, AgentProfile, Launch, PermissionDecision, PermissionHandler, PermissionRequest,
    StartRequest,
};
use serde_json::{Value, json};
use tempfile::TempDir;

pub struct FakeFixture {
    pub dir: TempDir,
    pub script: PathBuf,
    pub log: PathBuf,
    pub cwd: PathBuf,
    pub state_dir: PathBuf,
}

impl FakeFixture {
    pub fn new(script: &Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script_path = dir.path().join("script.json");
        std::fs::write(&script_path, serde_json::to_string_pretty(script).unwrap()).unwrap();
        let cwd = dir.path().join("repo");
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&cwd).unwrap();
        Self {
            script: script_path,
            log: dir.path().join("fake.jsonl"),
            cwd,
            state_dir,
            dir,
        }
    }

    pub fn runtime(&self) -> AcpRuntime {
        self.runtime_for(AgentProfile::devin())
    }

    pub fn wrapped_runtime(&self) -> AcpRuntime {
        let agent = env!("CARGO_BIN_EXE_crewdeck-fake-acp-agent");
        let (name, contents) = if cfg!(windows) {
            ("agent.cmd", format!("@echo off\r\n\"{agent}\" %*\r\n"))
        } else {
            ("agent", format!("#!/bin/sh\n\"{agent}\" \"$@\"\nexit $?\n"))
        };
        let wrapper = self.dir.path().join(name);
        std::fs::write(&wrapper, contents).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            &wrapper,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        self.runtime_launched_as(AgentProfile::devin(), Launch::new(wrapper))
    }

    pub fn runtime_for(&self, profile: AgentProfile) -> AcpRuntime {
        self.runtime_launched_as(
            profile,
            Launch::new(env!("CARGO_BIN_EXE_crewdeck-fake-acp-agent")),
        )
    }

    fn runtime_launched_as(&self, mut profile: AgentProfile, launch: Launch) -> AcpRuntime {
        profile.launch = launch;
        AcpRuntime::new(profile)
            .env(
                "CREWDECK_FAKE_ACP_SCRIPT",
                self.script.to_string_lossy().into_owned(),
            )
            .env(
                "CREWDECK_FAKE_ACP_LOG",
                self.log.to_string_lossy().into_owned(),
            )
            .env(
                "CLAUDE_CONFIG_DIR",
                self.dir.path().to_string_lossy().into_owned(),
            )
    }

    pub fn start_request(&self, permissions: Arc<dyn PermissionHandler>) -> StartRequest {
        StartRequest {
            cwd: self.cwd.clone(),
            state_dir: self.state_dir.clone(),
            model: Some("swe-2-1-medium".to_owned()),
            mode: None,
            permissions,
            mcp_servers: Vec::new(),
            shell_report: None,
            built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
            review_only: false,
            placement: crewdeck_acp::Placement::Local,
            github_tokens: crewdeck_acp::GitHubTokens::Inherited,
            sandbox: crewdeck_acp::SandboxPaths::default(),
        }
    }

    pub fn log_lines(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

pub fn take_workspace_rules(filesystem: &mut Value) -> serde_json::Map<String, Value> {
    let Some(Value::Object(rules)) = filesystem
        .as_object_mut()
        .unwrap()
        .remove(":workspace_roots")
    else {
        panic!("no workspace rules in {filesystem}");
    };
    rules
}

pub fn assert_workspace_rules(mut rules: serde_json::Map<String, Value>) {
    assert_eq!(rules.remove("."), Some(json!("write")));
    let denied = rules
        .iter()
        .map(|(rule, access)| {
            assert_eq!(access, "deny", "{rule}");
            glob::Pattern::new(rule).unwrap()
        })
        .collect::<Vec<_>>();
    let options = glob::MatchOptions {
        require_literal_separator: true,
        ..glob::MatchOptions::new()
    };
    let is_denied = |file: &str| {
        denied
            .iter()
            .any(|pattern| pattern.matches_with(file, options))
    };
    for file in [
        ".env",
        "sub/.env",
        ".env.",
        ".env.local",
        "sub/deep/.env.production",
        ".env.e",
        ".env.staging",
        ".env.test",
        ".env.exampl",
        ".env.examples",
        ".env.example.local",
        ".env.sampler",
        ".env.templates",
        ".npmrc",
        "sub/.yarnrc.yml",
        ".pypirc",
        ".netrc",
        ".git-credentials",
    ] {
        assert!(is_denied(file), "{file} is readable");
    }
    for file in [
        ".env.example",
        "sub/.env.sample",
        "sub/deep/.env.template",
        "config/dev.env",
        ".envrc",
        "src/main.rs",
    ] {
        assert!(!is_denied(file), "{file} is denied");
    }
}

pub fn process_running(pid: &str) -> bool {
    if cfg!(windows) {
        let output = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).contains(pid)
    } else {
        let output = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&output.stdout);
        output.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }
}

pub fn decision_handler(decision: PermissionDecision) -> Arc<dyn PermissionHandler> {
    Arc::new(move |_request| async move { decision })
}

pub fn recording_handler(
    decisions: Vec<PermissionDecision>,
) -> (
    Arc<dyn PermissionHandler>,
    Arc<Mutex<Vec<PermissionRequest>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let index = AtomicUsize::new(0);
    let handler = move |request: PermissionRequest| {
        let position = index.fetch_add(1, Ordering::SeqCst);
        let decision = decisions
            .get(position)
            .copied()
            .unwrap_or(PermissionDecision::Cancel);
        record.lock().unwrap().push(request);
        async move { decision }
    };
    (Arc::new(handler), seen)
}

pub fn base_script(turns: &Value) -> Value {
    json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [{"id":"devin-browser","name":"Devin browser","description":"Browser sign-in"}],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"},
            "_meta": {"fake": true}
        },
        "sessionNew": {"sessionId":"fake-session"},
        "turns": turns
    })
}

pub fn update_tool_call(id: &str) -> Value {
    json!({
        "sessionUpdate":"tool_call",
        "toolCallId":id,
        "title":"touch gate.txt",
        "name":"exec",
        "kind":"execute",
        "status":"pending",
        "rawInput":{"command":"touch gate.txt"}
    })
}

pub async fn close_session<S: crewdeck_acp::AgentSession>(session: S) {
    tokio::time::timeout(std::time::Duration::from_secs(8), session.close())
        .await
        .expect("close timed out")
        .unwrap();
}

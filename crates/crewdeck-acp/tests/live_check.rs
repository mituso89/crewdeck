#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use crewdeck_acp::AgentRuntime;
use crewdeck_acp::{AcpRuntime, CheckRequest, Credentials};

fn dirs() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("cwd");
    let state_dir = temp.path().join("state");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    (temp, cwd, state_dir)
}

async fn live_check(runtime: AcpRuntime, name: &str) {
    let (_temp, cwd, state_dir) = dirs();
    let report = runtime
        .check(CheckRequest {
            cwd,
            state_dir,
            credentials: Credentials::AgentLogin,
        })
        .await
        .unwrap();
    println!(
        "{name}: signed_in={:?} current_model={:?} models={}",
        report.signed_in,
        report.current_model,
        report
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(!report.models.is_empty());
}

#[tokio::test]
#[ignore]
async fn live_devin_check_reports_models() {
    live_check(AcpRuntime::devin(), "devin").await;
}

#[tokio::test]
#[ignore]
async fn live_claude_check_reports_models() {
    live_check(AcpRuntime::claude(), "claude").await;
}

#[tokio::test]
#[ignore]
async fn live_codex_check_reports_models() {
    live_check(AcpRuntime::codex(), "codex").await;
}

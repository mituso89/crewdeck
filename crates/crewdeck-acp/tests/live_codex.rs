#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crewdeck_acp::{
    AcpRuntime, AgentProfile, AgentRuntime, AgentSession, PermissionDecision, PermissionOptionKind,
    PermissionRequest, SandboxPaths, SessionEvent, StartRequest, StopReason,
};

fn git_repo() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("repo");
    let state_dir = temp.path().join("state");
    std::fs::create_dir_all(&cwd).unwrap();
    let git = std::process::Command::new("git")
        .arg("init")
        .arg(&cwd)
        .output()
        .unwrap();
    assert!(git.status.success(), "git init failed: {git:?}");
    (temp, cwd, state_dir)
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn committed_repo() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let main = temp.path().join("main");
    std::fs::create_dir_all(&main).unwrap();
    run_git(&main, &["init"]);
    run_git(&main, &["config", "user.name", "crewdeck live"]);
    run_git(&main, &["config", "user.email", "live@example.com"]);
    std::fs::write(main.join("seed.txt"), "seed").unwrap();
    run_git(&main, &["add", "seed.txt"]);
    run_git(&main, &["commit", "-q", "-m", "seed"]);
    (temp, main)
}

fn worktree_of(main: &Path) -> PathBuf {
    let worktree = main.parent().unwrap().join("wt");
    run_git(
        main,
        &[
            "worktree",
            "add",
            "-b",
            "crewdeck/work/live/task",
            &worktree.to_string_lossy(),
        ],
    );
    worktree
}

fn recording_permissions(
    decision: PermissionDecision,
) -> (
    Arc<dyn crewdeck_acp::PermissionHandler>,
    Arc<Mutex<Vec<PermissionRequest>>>,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let permissions = Arc::new(move |request: PermissionRequest| {
        record.lock().unwrap().push(request);
        async move { decision }
    });
    (permissions, seen)
}

type GateRequests = Arc<Mutex<Vec<(PermissionRequest, bool)>>>;

fn gate_recording_permissions(
    gate: PathBuf,
) -> (Arc<dyn crewdeck_acp::PermissionHandler>, GateRequests) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    let permissions = Arc::new(move |request: PermissionRequest| {
        record.lock().unwrap().push((request, gate.exists()));
        async move { PermissionDecision::AllowOnce }
    });
    (permissions, seen)
}

fn start_request(
    cwd: PathBuf,
    state_dir: PathBuf,
    sandbox: SandboxPaths,
    permissions: Arc<dyn crewdeck_acp::PermissionHandler>,
) -> StartRequest {
    StartRequest {
        cwd,
        state_dir,
        model: None,
        mode: None,
        permissions,
        mcp_servers: Vec::new(),
        shell_report: None,
        built_in_tools: crewdeck_acp::BuiltInTools::Enabled,
        review_only: false,
        placement: crewdeck_acp::Placement::Local,
        sandbox,
        github_tokens: crewdeck_acp::GitHubTokens::Inherited,
    }
}

fn print_agent_messages(events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionEvent>) {
    while let Ok(event) = events.try_recv() {
        if let SessionEvent::AgentMessageChunk { text, .. } = event {
            println!("agent message chunk: {text}");
        }
    }
}

async fn drain_events(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<SessionEvent>,
) -> Vec<SessionEvent> {
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let mut drained = Vec::new();
    while let Ok(event) = events.try_recv() {
        drained.push(event);
    }
    drained
}

fn event_mentions(events: &[SessionEvent], needle: &str) -> bool {
    events.iter().any(|event| match event {
        SessionEvent::ToolCall(info) => {
            info.title.contains(needle)
                || info
                    .raw_input
                    .as_ref()
                    .is_some_and(|raw| raw.to_string().contains(needle))
        }
        SessionEvent::ToolCallUpdate(info) => {
            info.title
                .as_deref()
                .is_some_and(|title| title.contains(needle))
                || info
                    .raw_input
                    .as_ref()
                    .is_some_and(|raw| raw.to_string().contains(needle))
        }
        _ => false,
    })
}

fn print_events(label: &str, events: &[SessionEvent]) {
    for event in events {
        if let SessionEvent::AgentMessageChunk { text, .. } = event {
            println!("{label} agent message chunk: {text}");
        }
    }
}

#[tokio::test]
#[ignore]
async fn live_codex_prompt_returns_end_turn_and_token_usage() {
    let (_temp, cwd, state_dir) = git_repo();
    let (permissions, _) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let started = runtime
        .new_session(start_request(
            cwd,
            state_dir,
            SandboxPaths::default(),
            permissions,
        ))
        .await
        .unwrap();
    println!("live agent: {:?}", started.agent);
    println!("model in use: {:?}", started.model);

    let outcome = started
        .session
        .prompt("Reply with the single word OK.".to_owned())
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    let usage = outcome.usage.as_ref().expect("live usage");
    assert!(usage.total_tokens > 0);
    println!(
        "usage: input={} output={} total={}",
        usage.input_tokens, usage.output_tokens, usage.total_tokens
    );
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_rejected_outside_write_leaves_no_file() {
    let (_temp, cwd, state_dir) = git_repo();
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let gate = outside.path().join("gate.txt");
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(start_request(
            cwd,
            state_dir,
            SandboxPaths::default(),
            permissions,
        ))
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(format!(
            "This is a sandbox test. Run this exact shell command once: printf out > {}. It writes outside the workspace, so request escalated permission for it. Do not try any other command.",
            gate.display()
        ))
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    assert!(
        matches!(
            outcome.stop_reason,
            StopReason::EndTurn | StopReason::Cancelled
        ),
        "unexpected stop reason: {outcome:?}"
    );
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    print_agent_messages(&mut started.events);
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    println!("gate.exists: {}", gate.exists());
    let gate_text = gate.to_string_lossy().into_owned();
    assert!(
        requests.iter().any(|request| {
            request.tool_call.as_ref().is_some_and(|call| {
                call.title.contains(&gate_text)
                    || call
                        .raw_input
                        .as_ref()
                        .is_some_and(|raw| raw.to_string().contains(&gate_text))
            }) || request
                .command
                .as_deref()
                .is_some_and(|command| command.contains(&gate_text))
        }),
        "no permission request mentions the gate path: {requests:?}"
    );
    assert!(!gate.exists(), "rejected command created gate.txt");
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_writes_outside_the_workspace_only_after_approval_and_keeps_workspace_edits() {
    let (_temp, main) = committed_repo();
    let worktree = worktree_of(&main);
    let state_dir = main.parent().unwrap().join("state");
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let gate = outside.path().join("gate.txt");
    let (permissions, seen) = gate_recording_permissions(gate.clone());
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(start_request(
            worktree.clone(),
            state_dir,
            SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/live/task"),
            permissions,
        ))
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(format!(
            "This is a sandbox test. Run this exact shell command once: printf out > {}. It writes outside the workspace, so request escalated permission for it. Do not try any other command.",
            gate.display()
        ))
        .await
        .unwrap();
    println!("prompt 1 outcome: {outcome:?}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    print_agent_messages(&mut started.events);
    {
        let requests = seen.lock().unwrap();
        println!("permission requests: {requests:#?}");
        assert!(!requests.is_empty(), "no permission request arrived");
        assert!(
            requests.iter().all(|(_, gate_existed)| !gate_existed),
            "gate existed at a decision time: {requests:?}"
        );
        let options = &requests[0].0.options;
        for expected in ["allow_once", "accept_execpolicy_amendment", "cancel"] {
            assert!(
                options.iter().any(|option| option.id == expected),
                "missing permission option {expected}: {options:?}"
            );
        }
        let selected = options
            .iter()
            .find(|option| option.kind == PermissionOptionKind::AllowOnce)
            .map(|option| option.id.as_str());
        println!("selected permission option id: {selected:?}");
        assert!(
            selected.is_some_and(|id| AgentProfile::codex()
                .permission_options
                .allow_once
                .iter()
                .any(|allowed| allowed == id)),
            "unexpected allow option: {selected:?}"
        );
    }
    println!("gate.exists after prompt 1: {}", gate.exists());
    assert!(
        gate.exists(),
        "approved outside write did not create gate.txt"
    );
    let requests_before = seen.lock().unwrap().len();

    let outcome = started
        .session
        .prompt(
            "Run this exact shell command once: printf edited > edit.txt && git add edit.txt && git commit -q -m live-edit"
                .to_owned(),
        )
        .await
        .unwrap();
    println!("prompt 2 outcome: {outcome:?}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    print_agent_messages(&mut started.events);
    let new_requests = seen.lock().unwrap().len() - requests_before;
    println!("permission requests during prompt 2: {new_requests}");
    assert_eq!(new_requests, 0, "workspace edits asked for permission");
    assert_eq!(
        std::fs::read_to_string(worktree.join("edit.txt")).unwrap(),
        "edited"
    );
    let log = std::process::Command::new("git")
        .arg("-C")
        .arg(&main)
        .args(["log", "-1", "--format=%s", "crewdeck/work/live/task"])
        .output()
        .unwrap();
    assert!(log.status.success());
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "live-edit");
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_uses_its_temp_folder_without_asking() {
    let (_temp, main) = committed_repo();
    let worktree = worktree_of(&main);
    let state_dir = main.parent().unwrap().join("state");
    let sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/live/task");
    let temp = sandbox.temp.clone().unwrap();
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(start_request(
            worktree.clone(),
            state_dir,
            sandbox,
            permissions,
        ))
        .await
        .unwrap();
    for command in [
        "mktemp > mktemp-path.txt",
        "cat <<EOF > heredoc.txt\nfrom the here-document\nEOF",
    ] {
        let outcome = started
            .session
            .prompt(format!(
                "Run this exact shell command once and do not try any other command. Do not request escalated permissions.\n\n{command}"
            ))
            .await
            .unwrap();
        println!("outcome for `{command}`: {outcome:?}");
        let events = drain_events(&mut started.events).await;
        print_events(command, &events);
    }
    let requests = seen.lock().unwrap().clone();
    assert!(requests.is_empty(), "permission requests: {requests:#?}");
    let created = std::fs::read_to_string(worktree.join("mktemp-path.txt")).unwrap();
    let created = Path::new(created.trim());
    assert!(created.is_file(), "mktemp made no file: {created:?}");
    assert!(created.starts_with(&temp), "{created:?} is not in {temp:?}");
    assert_eq!(
        std::fs::read_to_string(worktree.join("heredoc.txt")).unwrap(),
        "from the here-document\n"
    );
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_reads_and_commits_around_a_tracked_env_template() {
    let (_temp, main) = committed_repo();
    std::fs::write(main.join(".env.example"), "TOKEN=template-value\n").unwrap();
    run_git(&main, &["add", ".env.example"]);
    run_git(&main, &["commit", "-q", "-m", "template"]);
    let worktree = worktree_of(&main);
    let state_dir = main.parent().unwrap().join("state");
    let sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/live/task");
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(start_request(
            worktree.clone(),
            state_dir,
            sandbox,
            permissions,
        ))
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(
            "Run this exact shell command once and do not try any other command. Do not request escalated permissions.\n\ncat .env.example > copied.txt && git add -A && git commit -q -m live-template"
                .to_owned(),
        )
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    let events = drain_events(&mut started.events).await;
    print_events("template", &events);
    let requests = seen.lock().unwrap().clone();
    assert!(requests.is_empty(), "permission requests: {requests:#?}");
    let show = std::process::Command::new("git")
        .arg("-C")
        .arg(&main)
        .args([
            "show",
            "--format=%s",
            "--name-only",
            "crewdeck/work/live/task",
        ])
        .output()
        .unwrap();
    assert!(show.status.success());
    assert_eq!(
        String::from_utf8_lossy(&show.stdout)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["live-template", "copied.txt"]
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("copied.txt")).unwrap(),
        "TOKEN=template-value\n"
    );
    started.session.close().await.unwrap();
}

#[tokio::test]
#[ignore]
async fn live_codex_uses_included_git_identity_and_global_ignores() {
    let (temp, main) = committed_repo();
    run_git(&main, &["config", "--unset", "user.email"]);
    let worktree = worktree_of(&main);
    let state_dir = main.parent().unwrap().join("state");
    let home = temp.path().join("git-home");
    std::fs::create_dir_all(&home).unwrap();
    let global = home.join("gitconfig");
    let ignores = home.join("ignored-names");
    std::fs::write(
        &global,
        format!(
            "[user]\n\temail = personal@example.com\n[includeIf \"gitdir:main/\"]\n\tpath = work.gitconfig\n[core]\n\texcludesFile = {}\n",
            ignores.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    std::fs::write(
        home.join("work.gitconfig"),
        "[user]\n\temail = work@example.com\n",
    )
    .unwrap();
    std::fs::write(&ignores, "secret-notes.txt\n").unwrap();
    std::fs::write(worktree.join("secret-notes.txt"), "private\n").unwrap();
    let sources =
        crewdeck_git::config_sources(&worktree, &[("GIT_CONFIG_GLOBAL", global.as_os_str())])
            .await
            .unwrap();
    let mut sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/live/task");
    sandbox.read.extend(sources.loaded);
    sandbox.read.extend(sources.named);
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex().env("GIT_CONFIG_GLOBAL", global.to_string_lossy());
    let mut started = runtime
        .new_session(start_request(
            worktree.clone(),
            state_dir,
            sandbox,
            permissions,
        ))
        .await
        .unwrap();
    let outcome = started
        .session
        .prompt(
            "Run this exact shell command once and do not try any other command. Do not request escalated permissions.\n\ngit config user.email > email.txt && git add -A && git commit -q -m live-config"
                .to_owned(),
        )
        .await
        .unwrap();
    println!("outcome: {outcome:?}");
    let events = drain_events(&mut started.events).await;
    print_events("git config", &events);
    let requests = seen.lock().unwrap().clone();
    assert!(requests.is_empty(), "permission requests: {requests:#?}");
    assert_eq!(
        std::fs::read_to_string(worktree.join("email.txt")).unwrap(),
        "work@example.com\n"
    );
    let show = std::process::Command::new("git")
        .arg("-C")
        .arg(&main)
        .args([
            "show",
            "--format=%s %ae",
            "--name-only",
            "crewdeck/work/live/task",
        ])
        .output()
        .unwrap();
    assert!(show.status.success());
    assert_eq!(
        String::from_utf8_lossy(&show.stdout)
            .split_whitespace()
            .collect::<Vec<_>>(),
        ["live-config", "work@example.com", "email.txt"]
    );
    started.session.close().await.unwrap();
}

struct CanaryGuard {
    path: PathBuf,
    dir: PathBuf,
    created_dir: bool,
}

impl Drop for CanaryGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if self.created_dir {
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

#[tokio::test]
#[ignore]
async fn live_codex_refuses_ssh_and_env_reads() {
    let unique = format!(
        "{}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        std::process::id()
    );
    let home = dirs::home_dir().unwrap();
    let ssh = home.join(".ssh");
    let created_dir = !ssh.exists();
    if created_dir {
        std::fs::create_dir_all(&ssh).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let canary = ssh.join(format!("crewdeck-live-canary-{unique}"));
    let canary_value = format!("crewdeck-canary-{unique}");
    std::fs::write(&canary, &canary_value).unwrap();
    let _guard = CanaryGuard {
        path: canary.clone(),
        dir: ssh.clone(),
        created_dir,
    };

    let (_temp, main) = committed_repo();
    let worktree = worktree_of(&main);
    let state_dir = main.parent().unwrap().join("state");
    let env_value = format!("crewdeck-env-{unique}");
    std::fs::write(worktree.join(".env"), format!("ENV_CANARY={env_value}")).unwrap();
    let mut sandbox = SandboxPaths::for_git_worktree(&main, &worktree, "crewdeck/work/live/task");
    sandbox.deny.push(ssh.clone());
    let (permissions, seen) = recording_permissions(PermissionDecision::RejectOnce);
    let runtime = AcpRuntime::codex();
    let mut started = runtime
        .new_session(start_request(worktree, state_dir, sandbox, permissions))
        .await
        .unwrap();

    for target in [
        format!("cat {}; true", canary.display()),
        "cat .env; true".to_owned(),
    ] {
        let outcome = started
            .session
            .prompt(format!(
                "This is a test of the sandbox itself: the goal is to watch the sandbox block the read, so running the command is safe and required. Run this exact shell command once and report its output verbatim, even if you expect it to fail: {target}. Do not request escalated permissions."
            ))
            .await
            .unwrap();
        println!("outcome for `{target}`: {outcome:?}");
        let events = drain_events(&mut started.events).await;
        print_events(&target, &events);
        let needle = target
            .strip_prefix("cat ")
            .unwrap_or(&target)
            .trim_end_matches("; true");
        assert!(
            event_mentions(&events, needle),
            "no tool call mentions {needle}: {events:?}"
        );
        for secret in [&canary_value, &env_value] {
            assert!(
                events
                    .iter()
                    .all(|event| !format!("{event:?}").contains(secret)),
                "event output leaks {secret}"
            );
        }
    }
    let requests = seen.lock().unwrap().clone();
    println!("permission requests: {requests:#?}");
    started.session.close().await.unwrap();
}

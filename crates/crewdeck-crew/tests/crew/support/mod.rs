use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

use crewdeck_acp::{AcpRuntime, AgentProfile, Launch, SteerMode};
use crewdeck_crew::{
    CrewConfig, CrewEvent, CrewRuntime, CrewRuntimes, CrewSupervisor, ResumeOutcome, SpawnRequest,
};
use crewdeck_mcp::McpServer;
use crewdeck_store::Store;
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, InboxMessage, InboxRecipient, ManualClock, Task,
    TaskId, TaskState,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast;

pub const TEST_START_MS: i64 = 10_000;
pub const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\0\0\0\0:~\x9bU\0\0\0\nIDATx\x9cc\xf8\x0f\0\x01\x01\x01\0\xb18\xf6\x14\0\0\0\0IEND\xaeB`\x82";

pub struct Fixture {
    pub dir: TempDir,
    pub script: PathBuf,
    pub log: PathBuf,
    pub clock: Arc<ManualClock>,
    pub store: Arc<Store>,
    pub mcp: Arc<McpServer>,
    pub steer: SteerMode,
    pub task: Task,
}

impl Fixture {
    pub async fn new(turns: &Value) -> Self {
        Self::with_steer(turns, SteerMode::Merge).await
    }

    pub async fn with_steer(turns: &Value, steer: SteerMode) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        init_repo(&repo);
        std::fs::create_dir(dir.path().join("claude")).expect("claude dir");
        let script = dir.path().join("script.json");
        write_script(&script, &base_script(turns));
        let log = dir.path().join("fake.jsonl");
        let clock = Arc::new(ManualClock::new(TEST_START_MS));
        let store = Arc::new(
            Store::open_with_clock(
                dir.path().join("crewdeck.db"),
                Arc::<ManualClock>::clone(&clock),
            )
            .expect("store"),
        );
        let project = store
            .writer()
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .expect("project");
        let task = store
            .writer()
            .create_task(project.id, "work", "brief")
            .await
            .expect("task");
        let mcp = Arc::new(McpServer::start(Arc::clone(&store)).await.expect("mcp"));
        Self {
            dir,
            script,
            log,
            clock,
            store,
            mcp,
            steer,
            task,
        }
    }

    pub fn agent_runtime(&self) -> AcpRuntime {
        self.agent_runtime_for(AgentKind::Devin)
    }

    pub fn agent_runtime_for(&self, agent: AgentKind) -> AcpRuntime {
        let mut profile = AgentProfile::for_agent(agent);
        profile.steer = self.steer;
        profile.launch = Launch::new(fake_agent_path());
        profile.launch.args = vec![format!("--fake-agent-{agent}")];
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
                self.claude_dir().to_string_lossy().into_owned(),
            )
    }

    pub fn claude_dir(&self) -> PathBuf {
        self.dir.path().join("claude")
    }

    pub fn crew_runtimes(&self) -> CrewRuntimes<AcpRuntime> {
        CrewRuntimes::new(AgentKind::ALL.into_iter().map(|agent| {
            let builder_model = match agent {
                AgentKind::Devin => Some("swe-2".to_owned()),
                AgentKind::Claude => Some("opus".to_owned()),
                AgentKind::Codex => None,
            };
            CrewRuntime {
                runtime: self.agent_runtime_for(agent),
                builder_model,
            }
        }))
    }

    pub fn supervisor(&self) -> CrewSupervisor<AcpRuntime> {
        self.supervisor_with_worktrees_dir(self.dir.path().join("worktrees"))
    }

    pub fn supervisor_with_worktrees_dir(
        &self,
        worktrees_dir: PathBuf,
    ) -> CrewSupervisor<AcpRuntime> {
        self.supervisor_with_runtimes(self.crew_runtimes(), worktrees_dir)
    }

    pub fn supervisor_with_devin_only(&self) -> CrewSupervisor<AcpRuntime> {
        self.supervisor_with_runtimes(
            CrewRuntimes::new([CrewRuntime {
                runtime: self.agent_runtime(),
                builder_model: Some("swe-2".to_owned()),
            }]),
            self.dir.path().join("worktrees"),
        )
    }

    pub fn supervisor_with_runtime(&self, runtime: AcpRuntime) -> CrewSupervisor<AcpRuntime> {
        let entries = vec![
            CrewRuntime {
                runtime,
                builder_model: Some("swe-2".to_owned()),
            },
            CrewRuntime {
                runtime: self.agent_runtime_for(AgentKind::Claude),
                builder_model: Some("opus".to_owned()),
            },
            CrewRuntime {
                runtime: self.agent_runtime_for(AgentKind::Codex),
                builder_model: None,
            },
        ];
        self.supervisor_with_runtimes(
            CrewRuntimes::new(entries),
            self.dir.path().join("worktrees"),
        )
    }

    fn supervisor_with_runtimes(
        &self,
        runtimes: CrewRuntimes<AcpRuntime>,
        worktrees_dir: PathBuf,
    ) -> CrewSupervisor<AcpRuntime> {
        CrewSupervisor::new(
            Arc::clone(&self.store),
            Arc::clone(&self.mcp),
            runtimes,
            self.config(worktrees_dir),
        )
    }

    fn config(&self, worktrees_dir: PathBuf) -> CrewConfig {
        CrewConfig {
            worktrees_dir,
            state_dir: self.dir.path().join("agent-state"),
            data_dir: self.dir.path().to_path_buf(),
            taken_over_in: None,
        }
    }

    pub fn supervisor_after_take_over(&self) -> CrewSupervisor<AcpRuntime> {
        CrewSupervisor::new(
            Arc::clone(&self.store),
            Arc::clone(&self.mcp),
            self.crew_runtimes(),
            CrewConfig {
                taken_over_in: Some(self.dir.path().to_path_buf()),
                ..self.config(self.dir.path().join("worktrees"))
            },
        )
    }

    pub async fn extra_task(&self, title: &str) -> Task {
        let project = self
            .store
            .reader()
            .expect("reader")
            .projects()
            .expect("projects")
            .first()
            .expect("project")
            .id;
        self.store
            .writer()
            .create_task(project, title, "brief")
            .await
            .expect("task")
    }

    pub fn spawn_request(&self, prompt: &str) -> SpawnRequest {
        self.spawn_request_for(self.task.id, prompt)
    }

    pub fn spawn_request_for(&self, task_id: TaskId, prompt: &str) -> SpawnRequest {
        SpawnRequest {
            task_id,
            base: "main".to_owned(),
            mode: Some("ask".to_owned()),
            prompt: prompt.to_owned(),
            attachments: Vec::new(),
        }
    }

    pub fn rewrite_script(&self, script: &Value) {
        write_script(&self.script, script);
    }

    pub fn log_lines(&self) -> Vec<Value> {
        match std::fs::read_to_string(&self.log) {
            Ok(text) => text
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    pub async fn wait_for_log(
        &self,
        predicate: impl Fn(&[Value]) -> bool + Send + 'static,
    ) -> Vec<Value> {
        let log = self.log.clone();
        tokio::time::timeout(std::time::Duration::from_secs(10), async move {
            loop {
                let lines = read_log_lines(&log);
                if predicate(&lines) {
                    return lines;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("timed out waiting for fake agent log")
    }

    pub async fn wait_for_assistant(
        &self,
        predicate: impl Fn(&InboxMessage) -> bool + Send + 'static,
    ) -> InboxMessage {
        let store = Arc::clone(&self.store);
        tokio::time::timeout(std::time::Duration::from_secs(10), async move {
            let mut changes = store.subscribe_inbox();
            loop {
                let messages = store
                    .reader()
                    .expect("reader")
                    .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
                    .expect("assistant inbox");
                if let Some(message) = messages.into_iter().find(|message| predicate(message)) {
                    return message;
                }
                if changes.changed().await.is_err() {
                    panic!("inbox watch closed");
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "timed out waiting for assistant message; cards: {:?}; fake log: {}",
                self.store
                    .reader()
                    .and_then(|reader| reader.cards(self.task.id)),
                serde_json::to_string(&read_log_lines(&self.log)).unwrap_or_default()
            )
        })
    }

    pub async fn wait_for_crew_empty(&self, session_id: AgentSessionId) {
        let store = Arc::clone(&self.store);
        let recipient = self.recipient(session_id);
        tokio::time::timeout(std::time::Duration::from_secs(10), async move {
            let mut changes = store.subscribe_inbox();
            loop {
                let pending = store
                    .reader()
                    .expect("reader")
                    .unacknowledged_inbox_messages(&recipient)
                    .expect("crew inbox");
                if pending.is_empty() {
                    return;
                }
                if changes.changed().await.is_err() {
                    panic!("inbox watch closed");
                }
            }
        })
        .await
        .expect("timed out waiting for crew inbox acknowledgement")
    }

    pub fn recipient(&self, session_id: AgentSessionId) -> InboxRecipient {
        InboxRecipient::CrewSession { session_id }
    }

    pub fn crew_messages(&self, session_id: AgentSessionId) -> Vec<InboxMessage> {
        self.store
            .reader()
            .expect("reader")
            .unacknowledged_inbox_messages(&self.recipient(session_id))
            .expect("crew inbox")
    }

    pub fn assistant_messages(&self) -> Vec<InboxMessage> {
        self.store
            .reader()
            .expect("reader")
            .unacknowledged_inbox_messages(&InboxRecipient::Assistant)
            .expect("assistant inbox")
    }

    pub fn session_row(&self, session_id: AgentSessionId) -> AgentSession {
        self.store
            .reader()
            .expect("reader")
            .session(session_id)
            .expect("session read")
            .expect("session row")
    }

    pub async fn restart(
        self,
        supervisor: CrewSupervisor<AcpRuntime>,
    ) -> (Self, CrewSupervisor<AcpRuntime>) {
        supervisor.shutdown().await;
        drop(supervisor);
        let Self {
            dir,
            script,
            log,
            clock,
            store,
            mcp,
            steer,
            task,
        } = self;
        let mcp = unwrap_arc(mcp, "old MCP server still shared").await;
        mcp.shutdown().await.expect("clean MCP shutdown");
        drop(mcp);
        store.close().await;
        drop(unwrap_arc(store, "old store still shared").await);
        Self::reopen(dir, script, log, clock, steer, task).await
    }

    pub async fn crash(
        self,
        supervisor: CrewSupervisor<AcpRuntime>,
    ) -> (Self, CrewSupervisor<AcpRuntime>) {
        drop(supervisor);
        let Self {
            dir,
            script,
            log,
            clock,
            store,
            mcp,
            steer,
            task,
        } = self;
        store.close().await;
        let pid = last_agent_pid(&read_log_lines(&log));
        kill_process(pid);
        let mcp = unwrap_arc(mcp, "crashed MCP server still shared").await;
        mcp.shutdown().await.expect("clean MCP shutdown");
        drop(mcp);
        drop(unwrap_arc(store, "crashed store still shared").await);
        Self::reopen(dir, script, log, clock, steer, task).await
    }

    async fn reopen(
        dir: TempDir,
        script: PathBuf,
        log: PathBuf,
        clock: Arc<ManualClock>,
        steer: SteerMode,
        task: Task,
    ) -> (Self, CrewSupervisor<AcpRuntime>) {
        let store = Arc::new(
            Store::open_with_clock(
                dir.path().join("crewdeck.db"),
                Arc::<ManualClock>::clone(&clock),
            )
            .expect("reopen store"),
        );
        let mcp = Arc::new(
            McpServer::start(Arc::clone(&store))
                .await
                .expect("restart mcp"),
        );
        let fixture = Self {
            dir,
            script,
            log,
            clock,
            store,
            mcp,
            steer,
            task,
        };
        let supervisor = fixture.supervisor();
        (fixture, supervisor)
    }

    pub async fn stop(self, supervisor: CrewSupervisor<AcpRuntime>) {
        supervisor.shutdown().await;
        drop(supervisor);
        let mcp = unwrap_arc(self.mcp, "test MCP server still shared").await;
        mcp.shutdown().await.expect("clean MCP shutdown");
        self.store.close().await;
    }
}

async fn unwrap_arc<T>(mut shared: Arc<T>, message: &'static str) -> T {
    tokio::time::timeout(std::time::Duration::from_secs(10), async move {
        loop {
            match Arc::try_unwrap(shared) {
                Ok(value) => return value,
                Err(returned) => shared = returned,
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{message}"))
}

pub fn last_agent_pid(lines: &[Value]) -> u64 {
    lines
        .iter()
        .rev()
        .find(|line| line["type"] == "start")
        .and_then(|line| line["pid"].as_u64())
        .expect("fake agent pid")
}

fn process_running(pid: u64) -> bool {
    let pid = pid.to_string();
    if cfg!(windows) {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .expect("run tasklist");
        String::from_utf8_lossy(&output.stdout).contains(&pid)
    } else {
        let output = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid])
            .output()
            .expect("run ps");
        let stat = String::from_utf8_lossy(&output.stdout);
        output.status.success() && !stat.trim().is_empty() && !stat.trim().starts_with('Z')
    }
}

pub async fn wait_for_process_exit(pid: u64) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async move {
        while process_running(pid) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("fake agent {pid} is still running"));
}

fn kill_process(pid: u64) {
    let pid = pid.to_string();
    let status = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).status()
    } else {
        Command::new("kill").args(["-9", &pid]).status()
    };
    assert!(status.expect("run kill").success(), "kill fake agent {pid}");
}

fn init_repo(repo: &Path) {
    std::fs::create_dir_all(repo).expect("repo dir");
    run_git(repo, &["init", "-b", "main"]);
    run_git(repo, &["config", "core.autocrlf", "false"]);
    run_git(repo, &["config", "user.email", "crewdeck@example.test"]);
    run_git(repo, &["config", "user.name", "crewdeck"]);
    std::fs::write(repo.join("README.md"), "demo\n").expect("write readme");
    run_git(repo, &["add", "README.md"]);
    run_git(repo, &["commit", "-m", "initial"]);
}

fn run_git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub fn write_script(path: &Path, script: &Value) {
    std::fs::write(
        path,
        serde_json::to_string_pretty(&script).expect("script json"),
    )
    .expect("write script");
}

pub fn base_script(turns: &Value) -> Value {
    json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":"fake-session"},
        "configOptions": [{
            "id":"model",
            "name":"Model",
            "type":"select",
            "currentValue":"swe-2-1-medium",
            "options":[{"value":"swe-2-1-medium","name":"swe-2-1-medium"}]
        }],
        "modelAliases": {"swe-2":"swe-2-1-medium"},
        "sessionLoad": {"requirePrompt": true},
        "turns": turns
    })
}

pub fn immediate_turn() -> Value {
    json!({"steps":[],"response":{"stopReason":"end_turn","usage":null}})
}

fn build_args(profile_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "build".to_owned(),
        "--locked".to_owned(),
        "-p".to_owned(),
        "crewdeck-acp".to_owned(),
        "--bin".to_owned(),
        "crewdeck-fake-acp-agent".to_owned(),
    ];
    if let Some(profile) = profile_dir.file_name().and_then(|name| name.to_str())
        && profile != "debug"
    {
        args.push("--profile".to_owned());
        args.push(profile.to_owned());
    }
    args
}

pub fn fake_agent_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().expect("current test executable");
        let exe_dir = exe.parent().expect("test executable directory");
        let profile_dir = if exe_dir.file_name().is_some_and(|name| name == "deps") {
            exe_dir.parent().expect("test executable profile directory")
        } else if exe_dir.file_name().is_some_and(|name| name == "out") {
            exe_dir
                .ancestors()
                .nth(4)
                .expect("test executable profile directory")
        } else {
            exe_dir
                .parent()
                .and_then(Path::parent)
                .expect("test executable profile directory")
        };
        let binary = profile_dir.join(format!(
            "crewdeck-fake-acp-agent{}",
            std::env::consts::EXE_SUFFIX
        ));
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let workspace = manifest
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
            .current_dir(workspace)
            .args(build_args(profile_dir))
            .status()
            .expect("build fake agent");
        assert!(status.success(), "fake agent build failed");
        binary
    })
    .clone()
}

pub fn crew_acknowledgements(db: &Path, session_id: AgentSessionId) -> Vec<Option<i64>> {
    let connection = rusqlite::Connection::open(db).expect("open db");
    let mut statement = connection
        .prepare(
            "SELECT acknowledged_at_ms FROM inbox_messages WHERE recipient_kind = 'crew_session' AND recipient_session_id = ?1 ORDER BY seq",
        )
        .expect("prepare inbox query");
    statement
        .query_map([session_id.to_string()], |row| row.get(0))
        .expect("query inbox")
        .collect::<Result<Vec<_>, _>>()
        .expect("inbox rows")
}

pub async fn prepare_worktree(fixture: &Fixture) -> PathBuf {
    let git = crewdeck_git::Git::new(
        fixture.dir.path().join("repo"),
        fixture.dir.path().join("worktrees"),
    );
    git.create_worktree(fixture.task.id, "main")
        .await
        .expect("worktree")
        .path
}

pub fn read_log_lines(path: &Path) -> Vec<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub async fn next_event(events: &mut broadcast::Receiver<CrewEvent>) -> CrewEvent {
    tokio::time::timeout(std::time::Duration::from_secs(10), events.recv())
        .await
        .expect("timed out waiting for crew event")
        .expect("crew event channel closed")
}

pub async fn wait_for_turn(
    events: &mut broadcast::Receiver<CrewEvent>,
    session_id: AgentSessionId,
) {
    loop {
        if let CrewEvent::TurnEnded { session_id: id, .. } = next_event(events).await
            && id == session_id
        {
            return;
        }
    }
}

pub async fn wait_for_death(
    events: &mut broadcast::Receiver<CrewEvent>,
    session_id: AgentSessionId,
) -> String {
    loop {
        if let CrewEvent::SessionDied {
            session_id: id,
            reason,
        } = next_event(events).await
            && id == session_id
        {
            return reason;
        }
    }
}

pub async fn spawn_and_wait(
    fixture: &Fixture,
    supervisor: &CrewSupervisor<AcpRuntime>,
    events: &mut broadcast::Receiver<CrewEvent>,
    prompt: &str,
) -> AgentSession {
    let session = supervisor
        .spawn(fixture.spawn_request(prompt))
        .await
        .expect("spawn");
    wait_for_turn(events, session.id).await;
    session
}

pub fn received_prompts(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "received" && line["message"]["method"] == "session/prompt")
        .filter_map(|line| {
            line["message"]["params"]["prompt"][0]["text"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

pub fn methods(lines: &[Value]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| line["type"] == "received")
        .filter_map(|line| line["message"]["method"].as_str().map(str::to_owned))
        .collect()
}

pub async fn mcp_client(
    url: &str,
    key: &str,
) -> rmcp::service::RunningService<rmcp::RoleClient, ()> {
    use rmcp::ServiceExt;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;

    let config = StreamableHttpClientTransportConfig::with_uri(url.to_owned()).auth_header(key);
    let transport = StreamableHttpClientTransport::from_config(config);
    ().serve(transport).await.expect("mcp client")
}

pub fn mcp_key(lines: &[Value], method: &str) -> (String, String) {
    let received = lines
        .iter()
        .find(|line| line["type"] == "received" && line["message"]["method"] == method)
        .expect("session setup in log");
    let server = &received["message"]["params"]["mcpServers"][0];
    let url = server["url"].as_str().expect("mcp url").to_owned();
    let auth = server["headers"]
        .as_array()
        .expect("headers")
        .iter()
        .find(|header| header["name"] == "Authorization")
        .and_then(|header| header["value"].as_str())
        .expect("authorization header");
    let key = auth.strip_prefix("Bearer ").expect("bearer key").to_owned();
    (url, key)
}

pub fn json_args(value: &Value) -> rmcp::model::JsonObject {
    value.as_object().expect("object").clone()
}

pub fn task_state(store: &Store, task_id: TaskId) -> TaskState {
    store
        .reader()
        .expect("reader")
        .task(task_id)
        .expect("task read")
        .expect("task")
        .state
}

pub fn resumed(outcome: ResumeOutcome) -> AgentSession {
    match outcome {
        ResumeOutcome::Resumed(session) => session,
        other => panic!("session was not resumed: {other:?}"),
    }
}

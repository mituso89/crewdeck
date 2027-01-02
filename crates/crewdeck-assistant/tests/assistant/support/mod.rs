use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crewdeck_acp::{AcpRuntime, AgentProfile, Launch};
use crewdeck_assistant::{Assistant, AssistantConfig};
use crewdeck_crew::{CrewConfig, CrewRuntime, CrewRuntimes, CrewSupervisor};
use crewdeck_mcp::McpServer;
use crewdeck_store::{Reader, Store};
use crewdeck_types::{
    AgentKind, InboxMessage, InboxRecipient, Keys, ManualClock, Project, Task, TaskId,
};
use serde_json::{Value, json};
use tempfile::TempDir;

pub const TEST_START_MS: i64 = 10_000;
pub const WAIT: Duration = Duration::from_secs(60);

pub struct Fixture {
    reader: Mutex<Reader>,
    pub dir: TempDir,
    pub assistant_log: PathBuf,
    pub crew_log: PathBuf,
    pub store: Arc<Store>,
    pub mcp: Arc<McpServer>,
    pub project: Project,
    pub clock: ManualClock,
    pub pull_request_poll: Duration,
    pub gh_search_path: Option<std::ffi::OsString>,
    pub keys: Keys,
    assistant_script: PathBuf,
    crew_script: PathBuf,
}

impl Fixture {
    pub async fn new(assistant_turns: &Value, crew_turns: &Value) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let assistant_script = dir.path().join("assistant-script.json");
        let crew_script = dir.path().join("crew-script.json");
        write_script(
            &assistant_script,
            &base_script("assistant-session", assistant_turns),
        );
        write_script(&crew_script, &base_script("crew-session", crew_turns));
        let assistant_log = dir.path().join("assistant.jsonl");
        let crew_log = dir.path().join("crew.jsonl");
        let clock = ManualClock::new(TEST_START_MS);
        let store = Arc::new(
            Store::open_with_clock(dir.path().join("crewdeck.db"), Arc::new(clock.clone()))
                .expect("store"),
        );
        let reader = Mutex::new(store.reader().expect("reader"));
        let project = store
            .writer()
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .expect("project");
        let mcp = Arc::new(McpServer::start(Arc::clone(&store)).await.expect("mcp"));
        Self {
            reader,
            dir,
            assistant_log,
            crew_log,
            store,
            mcp,
            project,
            clock,
            pull_request_poll: Duration::from_secs(3600),
            gh_search_path: None,
            keys: Keys::default(),
            assistant_script,
            crew_script,
        }
    }

    pub fn replace_assistant_script(&self, script: &Value) {
        write_script(&self.assistant_script, script);
    }

    pub fn replace_crew_script(&self, script: &Value) {
        write_script(&self.crew_script, script);
    }

    pub fn assistant_runtime(&self) -> AcpRuntime {
        self.assistant_runtime_for(AgentProfile::devin())
    }

    pub fn assistant_runtime_for(&self, profile: AgentProfile) -> AcpRuntime {
        fake_runtime(
            profile,
            &fake_agent_path(),
            &self.assistant_script,
            &self.assistant_log,
        )
    }

    pub fn assistant_runtime_at(&self, program: &Path) -> AcpRuntime {
        fake_runtime(
            AgentProfile::devin(),
            program,
            &self.assistant_script,
            &self.assistant_log,
        )
    }

    pub fn crew_runtime_for(&self, agent: AgentKind) -> AcpRuntime {
        fake_runtime(
            AgentProfile::for_agent(agent),
            &fake_agent_path(),
            &self.crew_script,
            &self.crew_log,
        )
    }

    pub fn crew_runtimes(&self) -> CrewRuntimes<AcpRuntime> {
        CrewRuntimes::new(AgentKind::ALL.into_iter().map(|agent| {
            let builder_model = match agent {
                AgentKind::Devin => Some("swe-2".to_owned()),
                AgentKind::Claude => Some("opus".to_owned()),
                AgentKind::Codex => None,
            };
            CrewRuntime {
                runtime: self.crew_runtime_for(agent),
                builder_model,
            }
        }))
    }

    pub fn assistant_config(&self) -> AssistantConfig {
        AssistantConfig {
            cwd: self.dir.path().join("assistant-cwd"),
            state_dir: self.dir.path().join("assistant-state"),
            model: Some("swe-2-1-medium".to_owned()),
            mode: Some("ask".to_owned()),
            crew_mode: None,
            restart_delay: Duration::from_millis(20),
            pull_request_poll: self.pull_request_poll,
            gh_search_path: self.gh_search_path.clone(),
            keys: self.keys.clone(),
        }
    }

    pub fn supervisor(&self) -> CrewSupervisor<AcpRuntime> {
        self.supervisor_with_state_dir(self.dir.path().join("crew-state"))
    }

    pub fn supervisor_with_state_dir(&self, state_dir: PathBuf) -> CrewSupervisor<AcpRuntime> {
        CrewSupervisor::new(
            Arc::clone(&self.store),
            Arc::clone(&self.mcp),
            self.crew_runtimes(),
            CrewConfig {
                worktrees_dir: self.dir.path().join("worktrees"),
                state_dir,
                data_dir: self.dir.path().to_path_buf(),
                taken_over_in: None,
            },
        )
    }

    pub async fn start(&self) -> (Assistant, CrewSupervisor<AcpRuntime>) {
        self.start_with_crew(self.supervisor()).await
    }

    pub async fn start_with_nested_crew_state(&self) -> (Assistant, CrewSupervisor<AcpRuntime>) {
        let crew = self.supervisor_with_state_dir(self.dir.path().join("repo").join("crew-state"));
        self.start_with_crew(crew).await
    }

    pub async fn start_with_crew(
        &self,
        crew: CrewSupervisor<AcpRuntime>,
    ) -> (Assistant, CrewSupervisor<AcpRuntime>) {
        let assistant = Assistant::start(
            Arc::clone(&self.store),
            Arc::clone(&self.mcp),
            self.assistant_runtime(),
            crew.clone(),
            self.assistant_config(),
        )
        .await
        .expect("start assistant");
        (assistant, crew)
    }

    pub async fn post_user(&self, text: &str) -> InboxMessage {
        self.store
            .writer()
            .post_user_message(self.project.id, text.to_owned())
            .await
            .expect("post user message")
    }

    pub fn read<T>(&self, query: impl FnOnce(&Reader) -> crewdeck_store::Result<T>) -> T {
        let result = query(&self.reader.lock().expect("reader lock"));
        result.expect("read the store")
    }

    pub fn assistant_messages(&self) -> Vec<InboxMessage> {
        self.read(|reader| reader.unacknowledged_inbox_messages(&InboxRecipient::Assistant))
    }

    pub fn tasks(&self) -> Vec<Task> {
        self.read(|reader| reader.tasks(self.project.id))
    }

    pub fn sessions(&self, task_id: TaskId) -> Vec<crewdeck_types::AgentSession> {
        self.read(|reader| reader.sessions(task_id))
    }

    pub async fn wait_for_assistant_log(&self, predicate: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let mut lines = Vec::new();
        self.wait_through_steps(
            || {
                lines = read_log_lines(&self.assistant_log);
                predicate(&lines)
            },
            "the assistant log",
        )
        .await;
        lines
    }

    pub async fn wait_for_crew_log(
        &self,
        predicate: impl Fn(&[Value]) -> bool + Send + 'static,
    ) -> Vec<Value> {
        wait_for_log(&self.crew_log, predicate).await
    }

    pub async fn wait_for_crew_reports(&self, count: usize) {
        let db = self.dir.path().join("crewdeck.db");
        tokio::time::timeout(WAIT, async move {
            let connection = rusqlite::Connection::open(&db).expect("open db");
            loop {
                let found: i64 = connection
                    .query_row(
                        "SELECT COUNT(*) FROM inbox_messages
                         WHERE recipient_kind = 'assistant'
                           AND json_extract(body, '$.type') = 'crewReport'",
                        [],
                        |row| row.get(0),
                    )
                    .expect("count crew reports");
                if usize::try_from(found).expect("report count") >= count {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("timed out waiting for a crew report");
    }

    pub async fn wait_for_assistant_empty(&self) {
        self.wait_through_steps(
            || self.assistant_messages().is_empty(),
            "the assistant inbox to empty",
        )
        .await;
    }

    pub async fn wait_through_steps(&self, mut check: impl FnMut() -> bool, what: &str) {
        let mut progress = self.progress();
        let mut last_step = Instant::now();
        while !check() {
            let now = self.progress();
            if now != progress {
                progress = now;
                last_step = Instant::now();
            }
            assert!(
                last_step.elapsed() < WAIT,
                "timed out waiting for {what}: nothing happened for {WAIT:?}; assistant log so far:\n{}",
                std::fs::read_to_string(&self.assistant_log).unwrap_or_default()
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    fn progress(&self) -> (usize, usize, u64) {
        let events = self
            .tasks()
            .iter()
            .map(|task| self.read(|reader| reader.events(task.id)).len())
            .sum();
        let logged = std::fs::metadata(&self.assistant_log).map_or(0, |log| log.len());
        (events, self.assistant_messages().len(), logged)
    }

    pub async fn stop(self, assistant: Assistant, crew: CrewSupervisor<AcpRuntime>) {
        assistant.shutdown().await.expect("assistant shutdown");
        self.stop_without_assistant(crew).await;
    }

    pub async fn stop_without_assistant(self, crew: CrewSupervisor<AcpRuntime>) {
        crew.shutdown().await;
        drop(crew);
        let mcp = unwrap_arc(self.mcp, "test MCP server still shared").await;
        mcp.shutdown().await.expect("clean MCP shutdown");
        self.store.close().await;
    }
}

pub fn run_with_three_quarters_of_the_stack(work: impl Future<Output = ()>) {
    const USUAL_STACK: usize = 2 * 1024 * 1024;

    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("smaller-stack")
        .thread_stack_size(USUAL_STACK / 4 * 3)
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(work);
}

fn fake_runtime(
    mut profile: AgentProfile,
    program: &Path,
    script: &Path,
    log: &Path,
) -> AcpRuntime {
    profile.launch = Launch::new(program);
    AcpRuntime::new(profile)
        .env(
            "CREWDECK_FAKE_ACP_SCRIPT",
            script.to_string_lossy().into_owned(),
        )
        .env("CREWDECK_FAKE_ACP_LOG", log.to_string_lossy().into_owned())
        .env(
            "CLAUDE_CONFIG_DIR",
            log.with_file_name("claude").to_string_lossy().into_owned(),
        )
}

pub fn init_repo(repo: &Path) {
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

pub fn git_output(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn write_script(path: &Path, script: &Value) {
    std::fs::write(
        path,
        serde_json::to_string_pretty(script).expect("script json"),
    )
    .expect("write script");
}

pub fn base_script(session_id: &str, turns: &Value) -> Value {
    json!({
        "initialize": {
            "loadSession": true,
            "close": true,
            "authMethods": [],
            "agentInfo": {"name":"fake-acp","title":"Fake ACP","version":"1.0"}
        },
        "sessionNew": {"sessionId":session_id},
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

fn build_args(profile_dir: &Path, package: &str, program: &str) -> Vec<String> {
    let mut args = vec![
        "build".to_owned(),
        "--locked".to_owned(),
        "-p".to_owned(),
        package.to_owned(),
        "--bin".to_owned(),
        program.to_owned(),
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
    PATH.get_or_init(|| build_fake("crewdeck-acp", "crewdeck-fake-acp-agent"))
        .clone()
}

pub fn fake_program_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_fake("crewdeck-process", "crewdeck-fake-program"))
        .clone()
}

fn fake_gh_path() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build_fake("crewdeck-forge", "crewdeck-fake-gh"))
        .clone()
}

fn build_fake(package: &str, program: &str) -> PathBuf {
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
    let binary = profile_dir.join(format!("{program}{}", std::env::consts::EXE_SUFFIX));
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()))
        .current_dir(workspace)
        .args(build_args(profile_dir, package, program))
        .status()
        .expect("build fake agent");
    assert!(status.success(), "fake agent build failed");
    binary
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

pub async fn wait_for_log(
    path: &Path,
    predicate: impl Fn(&[Value]) -> bool + Send + 'static,
) -> Vec<Value> {
    let path = path.to_owned();
    let failure_path = path.clone();
    tokio::time::timeout(WAIT, async move {
        loop {
            let lines = read_log_lines(&path);
            if predicate(&lines) {
                return lines;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for fake agent log; log so far:\n{}",
            std::fs::read_to_string(&failure_path).unwrap_or_default()
        )
    })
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

pub fn mcp_results(lines: &[Value], tool: &str) -> Vec<Value> {
    lines
        .iter()
        .filter(|line| line["type"] == "mcpResult" && line["tool"] == tool)
        .cloned()
        .collect()
}

pub fn permission_step() -> Value {
    json!({
        "type":"permission",
        "toolCall":{
            "toolCallId":"call-1",
            "title":"touch gate.txt",
            "kind":"execute",
            "status":"pending",
            "_meta":{"cognition.ai/editableCommand":"touch gate.txt"}
        },
        "options":[
            {"optionId":"allow_once","name":"Allow","kind":"allow_once"},
            {"optionId":"reject_once","name":"Reject","kind":"reject_once"}
        ]
    })
}

pub async fn wait_until(mut check: impl FnMut() -> bool + Send) {
    tokio::time::timeout(WAIT, async move {
        loop {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("timed out waiting for condition");
}

pub async fn unwrap_arc<T>(mut shared: Arc<T>, message: &'static str) -> T {
    tokio::time::timeout(WAIT, async move {
        loop {
            match Arc::try_unwrap(shared) {
                Ok(value) => return value,
                Err(returned) => shared = returned,
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{message}"))
}

pub struct FakeGh {
    pub state: PathBuf,
    pub log: PathBuf,
    pub search_path: std::ffi::OsString,
}

impl FakeGh {
    pub fn install(dir: &Path, repo: &Path) -> Self {
        const ORIGIN: &str = "https://github.com/acme/demo.git";
        let remote = dir.join("origin.git");
        run_git(dir, &["init", "-q", "--bare", "origin.git"]);
        run_git(repo, &["remote", "add", "origin", ORIGIN]);
        run_git(
            repo,
            &[
                "config",
                &format!("url.{}.insteadOf", remote.display()),
                ORIGIN,
            ],
        );
        run_git(repo, &["push", "-q", "origin", "main"]);
        let bin = dir.join("gh-bin");
        std::fs::create_dir_all(&bin).expect("gh dir");
        let state = dir.join("gh-state.json");
        let log = dir.join("gh-log.jsonl");
        std::fs::write(&state, json!({ "remote": remote }).to_string()).expect("gh state");
        std::fs::write(
            bin.join("crewdeck-fake-gh-config.json"),
            json!({ "state": state, "log": log }).to_string(),
        )
        .expect("gh config");
        let program = bin.join(format!("gh{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(fake_gh_path(), &program).expect("copy fake gh");
        let mut paths = vec![bin];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        Self {
            state,
            log,
            search_path: std::env::join_paths(paths).expect("search path"),
        }
    }

    pub fn state(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(&self.state).expect("gh state"))
            .expect("gh state json")
    }

    pub fn commands(&self, name: &str) -> usize {
        read_log_lines(&self.log)
            .iter()
            .filter(|line| line["args"][0] == "pr" && line["args"][1] == name)
            .count()
    }

    fn save(&self, state: &Value) {
        let next = self.state.with_extension("next");
        std::fs::write(&next, state.to_string()).expect("next gh state");
        std::fs::rename(next, &self.state).expect("gh state");
    }

    pub fn set(&self, field: &str, value: Value) {
        let mut state = self.state();
        state[field] = value;
        self.save(&state);
    }

    pub fn set_pr(&self, field: &str, value: Value) {
        let mut state = self.state();
        state["prs"][0][field] = value;
        self.save(&state);
    }
}

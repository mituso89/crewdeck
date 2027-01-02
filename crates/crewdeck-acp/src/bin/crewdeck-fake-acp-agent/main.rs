use std::collections::HashMap;
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_types::AgentSessionId;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};

struct State {
    script: Value,
    session_id: String,
    next_turn: usize,
    permission_replies: HashMap<String, oneshot::Sender<Value>>,
    steer_waiter: Option<oneshot::Sender<Value>>,
    mcp_servers: Vec<Value>,
    mcp_clients: HashMap<String, McpClientState>,
    saved: HashMap<String, Value>,
    log_path: String,
    session_cwd: PathBuf,
    session_hooks: Value,
    limited_tools: Option<Vec<Value>>,
    reports_init: bool,
    chosen_model: Option<Value>,
    modes: HashMap<String, Value>,
}

impl State {
    fn mode_of(&self, session_id: &str) -> Value {
        self.modes
            .get(session_id)
            .or_else(|| self.script.get("startMode"))
            .cloned()
            .unwrap_or_else(|| json!("default"))
    }
}

struct McpClientState {
    session_id: Option<String>,
    initialized: bool,
    next_id: u64,
}

const STEP_TIMEOUT: Duration = Duration::from_secs(60);

type Shared = Arc<tokio::sync::Mutex<State>>;
type Log = Arc<Mutex<std::fs::File>>;
type Outgoing = mpsc::UnboundedSender<(Value, Option<oneshot::Sender<()>>)>;

struct TurnDrive {
    shared: Shared,
    outgoing: Outgoing,
    cancel_rx: broadcast::Receiver<()>,
    log: Log,
}

#[derive(Debug, thiserror::Error)]
enum FakeError {
    #[error("environment variable {name} is unavailable: {source}")]
    Env {
        name: &'static str,
        source: std::env::VarError,
    },
    #[error("agent task failed: {0}")]
    Task(#[source] tokio::task::JoinError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

type FakeResult<T> = Result<T, FakeError>;

fn fake_auth_status(argv0: Option<&str>) -> FakeResult<()> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        candidates.push(exe.with_extension("auth"));
    }
    if let Some(argv0) = argv0 {
        candidates.push(PathBuf::from(argv0).with_extension("auth"));
    }
    let Some(auth_path) = candidates.into_iter().find(|path| path.is_file()) else {
        eprintln!("fake auth status is not configured");
        std::process::exit(2);
    };
    let status: Value = serde_json::from_str(&std::fs::read_to_string(auth_path)?)?;
    if let Some(stdout) = status["stdout"].as_str() {
        std::io::stdout().write_all(stdout.as_bytes())?;
    }
    if let Some(stderr) = status["stderr"].as_str() {
        std::io::stderr().write_all(stderr.as_bytes())?;
    }
    std::io::stdout().flush()?;
    std::io::stderr().flush()?;
    std::process::exit(status["exitCode"].as_i64().unwrap_or(0) as i32);
}

#[tokio::main]
async fn main() -> FakeResult<()> {
    let argv: Vec<String> = std::env::args().collect();
    if argv.get(1).is_some_and(|arg| arg == "auth")
        && argv.get(2).is_some_and(|arg| arg == "status")
    {
        fake_auth_status(argv.first().map(|arg| arg.as_str()))?;
    }
    let argument = |name: &str| {
        argv.windows(2)
            .find(|pair| pair[0] == name)
            .map(|pair| pair[1].clone())
    };
    let script_path = argument("--script")
        .or_else(|| std::env::var("CREWDECK_FAKE_ACP_SCRIPT").ok())
        .ok_or(FakeError::Env {
            name: "CREWDECK_FAKE_ACP_SCRIPT",
            source: std::env::VarError::NotPresent,
        })?;
    let log_path = argument("--log")
        .or_else(|| std::env::var("CREWDECK_FAKE_ACP_LOG").ok())
        .ok_or(FakeError::Env {
            name: "CREWDECK_FAKE_ACP_LOG",
            source: std::env::VarError::NotPresent,
        })?;
    let mut script: Value = serde_json::from_str(&std::fs::read_to_string(script_path)?)?;
    if argv.iter().any(|arg| arg == "--cloud")
        && let Some(options) = script.get("cloudConfigOptions").cloned()
    {
        script["configOptions"] = options;
    }
    if let Some(model) = argument("--model") {
        let key = model.replace('~', "~0").replace('/', "~1");
        if let Some(turns) = script.pointer(&format!("/modelTurns/{key}")) {
            script["turns"] = turns.clone();
        }
        if let Some(error) = script.pointer(&format!("/modelErrors/{key}")).cloned() {
            script["sessionNew"]["error"] = error;
        }
        let resolved = script
            .pointer(&format!("/modelAliases/{key}"))
            .and_then(Value::as_str)
            .unwrap_or(&model)
            .to_owned();
        if let Some(options) = script
            .get_mut("configOptions")
            .and_then(Value::as_array_mut)
        {
            for option in options
                .iter_mut()
                .filter(|option| option["id"].as_str() == Some("model"))
            {
                option["currentValue"] = json!(resolved.clone());
            }
        }
    }
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.is_empty()
    {
        substitute_env_marker(&mut script, "$ANTHROPIC_API_KEY", &key);
    }
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let config = argv
        .windows(2)
        .find(|pair| pair[0] == "--config")
        .map(|pair| std::fs::read_to_string(&pair[1]))
        .transpose()?;
    let session_id = script
        .pointer("/sessionNew/sessionId")
        .and_then(Value::as_str)
        .unwrap_or("fake-session")
        .replace("{unique}", &AgentSessionId::new().to_string());
    let log = Arc::new(Mutex::new(log_file));
    append_log(
        &log,
        &json!({
            "type":"start",
            "pid":std::process::id(),
            "sessionId":session_id,
            "argv":argv,
            "config":config,
            "env":{
                "ANTHROPIC_API_KEY":std::env::var("ANTHROPIC_API_KEY").ok(),
                "ANTHROPIC_AUTH_TOKEN":std::env::var("ANTHROPIC_AUTH_TOKEN").ok(),
                "GH_TOKEN":std::env::var("GH_TOKEN").ok(),
                "GITHUB_TOKEN":std::env::var("GITHUB_TOKEN").ok(),
                "GH_ENTERPRISE_TOKEN":std::env::var("GH_ENTERPRISE_TOKEN").ok(),
                "GITHUB_ENTERPRISE_TOKEN":std::env::var("GITHUB_ENTERPRISE_TOKEN").ok(),
                "GITLAB_TOKEN":std::env::var("GITLAB_TOKEN").ok(),
                "GITLAB_ACCESS_TOKEN":std::env::var("GITLAB_ACCESS_TOKEN").ok(),
                "OAUTH_TOKEN":std::env::var("OAUTH_TOKEN").ok(),
                "AZURE_DEVOPS_EXT_PAT":std::env::var("AZURE_DEVOPS_EXT_PAT").ok(),
                "SYSTEM_ACCESSTOKEN":std::env::var("SYSTEM_ACCESSTOKEN").ok(),
                "PATH":std::env::var("PATH").ok(),
                "CREWDECK_AGENT_SESSION":std::env::var("CREWDECK_AGENT_SESSION").ok(),
                "CODEX_CONFIG":std::env::var("CODEX_CONFIG").ok(),
                "CODEX_PATH":std::env::var("CODEX_PATH").ok(),
                "TMPDIR":std::env::var("TMPDIR").ok(),
                "TMP":std::env::var("TMP").ok(),
                "TEMP":std::env::var("TEMP").ok(),
                "TMPPREFIX":std::env::var("TMPPREFIX").ok(),
                "DEVIN_PERMISSION_MODE":std::env::var("DEVIN_PERMISSION_MODE").ok(),
            }
        }),
    )?;
    let shared = Arc::new(tokio::sync::Mutex::new(State {
        script: script.clone(),
        session_id: session_id.clone(),
        next_turn: 0,
        permission_replies: HashMap::new(),
        steer_waiter: None,
        mcp_servers: Vec::new(),
        mcp_clients: HashMap::new(),
        saved: HashMap::new(),
        log_path: log_path.clone(),
        session_cwd: PathBuf::from("."),
        session_hooks: Value::Null,
        limited_tools: None,
        reports_init: false,
        chosen_model: None,
        modes: HashMap::new(),
    }));
    let (outgoing, mut outgoing_rx) =
        mpsc::unbounded_channel::<(Value, Option<oneshot::Sender<()>>)>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some((message, flushed)) = outgoing_rx.recv().await {
            let line = serde_json::to_string(&message)?;
            stdout.write_all(format!("{line}\n").as_bytes()).await?;
            stdout.flush().await?;
            if let Some(flushed) = flushed {
                let _ = flushed.send(());
            }
        }
        Ok::<(), FakeError>(())
    });
    let (cancel_tx, _) = broadcast::channel::<()>(16);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        append_log(
            &log,
            &json!({"type":"received","message":serde_json::from_str::<Value>(&line).unwrap_or(Value::Null)}),
        )?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method").is_none() {
            route_response(&shared, &log, &message).await?;
            continue;
        }
        let method = message["method"].as_str().unwrap_or("");
        match method {
            "initialize" => {
                if let Some(text) = script.pointer("/initialize/stderr").and_then(Value::as_str) {
                    write_stderr(text)?;
                }
                if script.pointer("/initialize/exit").and_then(Value::as_bool) == Some(true) {
                    append_log(&log, &json!({"type":"exit"}))?;
                    std::process::exit(2);
                }
                if let Some(ms) = script
                    .pointer("/initialize/sleepMs")
                    .and_then(Value::as_u64)
                {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Some(id) = message.get("id") {
                    send(&outgoing, initialize_response(id, &script));
                }
            }
            "auth/status" => {
                if let Some(id) = message.get("id") {
                    if script
                        .pointer("/authStatus/methodNotFound")
                        .and_then(Value::as_bool)
                        == Some(true)
                    {
                        send(
                            &outgoing,
                            error_message(id, &json!({"code":-32601,"message":"Method not found"})),
                        );
                    } else if let Some(error) = script.pointer("/authStatus/error") {
                        send(&outgoing, error_message(id, error));
                    } else {
                        let state = script
                            .pointer("/authStatus/state")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        send(&outgoing, result_message(id, &json!({"state":state})));
                    }
                }
            }
            "session/new" if is_start_check(&message) => {
                if let Some(id) = message.get("id") {
                    let response = match script.pointer("/sessionNew/error") {
                        Some(error) => error_message(id, error),
                        None => result_message(
                            id,
                            &json!({
                                "sessionId":START_CHECK_SESSION,
                                "configOptions":script.get("configOptions").cloned().unwrap_or(Value::Null),
                            }),
                        ),
                    };
                    remember_session_request(&shared, &message).await;
                    send(&outgoing, response);
                }
            }
            "session/new" => {
                remember_session_request(&shared, &message).await;
                if script.pointer("/sessionNew/hang").and_then(Value::as_bool) == Some(true) {
                    std::future::pending::<()>().await;
                }
                if let Some(ms) = script
                    .pointer("/sessionNew/sleepMs")
                    .and_then(Value::as_u64)
                {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Some(id) = message.get("id") {
                    let response = match script.pointer("/sessionNew/error") {
                        Some(error) => error_message(id, error),
                        None => result_message(
                            id,
                            &json!({
                                "sessionId":session_id,
                                "modes":script.get("modes").cloned().unwrap_or(Value::Null),
                                "configOptions":script.get("configOptions").cloned().unwrap_or(Value::Null),
                            }),
                        ),
                    };
                    send(&outgoing, response);
                    if let Some(update) = script.pointer("/sessionNew/update") {
                        send(&outgoing, update_message(&session_id, update));
                    }
                }
            }
            "session/load" => {
                remember_session_request(&shared, &message).await;
                if let Some(ms) = script
                    .pointer("/sessionLoad/sleepMs")
                    .and_then(Value::as_u64)
                {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Some(path) = script
                    .pointer("/sessionLoad/waitForFile")
                    .and_then(Value::as_str)
                {
                    tokio::time::timeout(STEP_TIMEOUT, async {
                        while !std::path::Path::new(path).exists() {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    })
                    .await
                    .map_err(|_elapsed| step_timeout("sessionLoad.waitForFile"))?;
                }
                if let Some(id) = message.get("id") {
                    let loaded_session = message
                        .pointer("/params/sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or(&session_id)
                        .to_owned();
                    shared.lock().await.session_id = loaded_session.clone();
                    if let Some(error) = script.pointer("/sessionLoad/error") {
                        send(&outgoing, error_message(id, error));
                    } else if script
                        .pointer("/sessionLoad/requirePrompt")
                        .and_then(Value::as_bool)
                        == Some(true)
                        && !was_prompted(&log_path, &loaded_session)?
                    {
                        send(
                            &outgoing,
                            error_message(
                                id,
                                &json!({"code":-32016,"message":"Session not found"}),
                            ),
                        );
                    } else {
                        if let Some(updates) = script
                            .pointer("/sessionLoad/updates")
                            .and_then(Value::as_array)
                        {
                            for update in updates {
                                send(&outgoing, update_message(&loaded_session, update));
                            }
                        }
                        send(
                            &outgoing,
                            result_message(
                                id,
                                &json!({"configOptions":script.get("configOptions").cloned().unwrap_or(Value::Null)}),
                            ),
                        );
                    }
                }
            }
            "session/set_mode" => {
                if let Some(id) = message.get("id")
                    && script.pointer("/setMode/unanswered") != Some(&Value::Bool(true))
                {
                    let session = message["params"]["sessionId"].as_str().unwrap_or("");
                    let ignored = script
                        .pointer("/setMode/ignoredFor")
                        .and_then(Value::as_array)
                        .is_some_and(|sessions| sessions.iter().any(|id| id == session));
                    let response = match script.pointer("/setMode/error") {
                        Some(error) => error_message(id, error),
                        None => result_message(id, &json!({})),
                    };
                    if response.get("error").is_none() && !ignored {
                        shared
                            .lock()
                            .await
                            .modes
                            .insert(session.to_owned(), message["params"]["modeId"].clone());
                    }
                    send(&outgoing, response);
                }
            }
            "session/set_title" => {
                if let Some(id) = message.get("id") {
                    let response = match script.pointer("/setTitle/error") {
                        Some(error) => error_message(id, error),
                        None => result_message(id, &json!({"title":message["params"]["title"]})),
                    };
                    send(&outgoing, response);
                }
            }
            "session/set_config_option" => {
                if message["params"]["configId"] == "model" {
                    let chosen = message["params"]["value"].clone();
                    let resolved = chosen
                        .as_str()
                        .and_then(|model| script["resolvedModels"].get(model))
                        .cloned();
                    shared.lock().await.chosen_model = Some(resolved.unwrap_or(chosen));
                }
                let refusal = message["params"]["value"]
                    .as_str()
                    .filter(|_| message["params"]["configId"] == "model")
                    .and_then(|model| script["refusedModels"].get(model));
                if let Some(id) = message.get("id")
                    && let Some(error) =
                        refusal.or_else(|| script.pointer("/setConfigOption/error"))
                {
                    send(&outgoing, error_message(id, error));
                } else if let Some(id) = message.get("id")
                    && script.pointer("/setConfigOption/unanswered") != Some(&Value::Bool(true))
                {
                    let mut options = selected_config_options(&script, &message);
                    if script.get("startMode").is_some()
                        && let Some(options) = options.as_array_mut()
                    {
                        let session = message["params"]["sessionId"].as_str().unwrap_or("");
                        options.push(mode_option(&shared.lock().await.mode_of(session)));
                    }
                    send(
                        &outgoing,
                        result_message(id, &json!({"configOptions":options})),
                    );
                }
            }
            "session/delete" => {
                if let Some(id) = message.get("id") {
                    send(&outgoing, result_message(id, &json!({})));
                }
            }
            "session/close" => {
                if let Some(ms) = script
                    .pointer("/sessionClose/sleepMs")
                    .and_then(Value::as_u64)
                {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                let close_session = message
                    .pointer("/params/sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if script
                    .pointer("/sessionClose/exitFirst")
                    .and_then(Value::as_bool)
                    == Some(true)
                    && close_request_count(&log_path, close_session)? == 1
                {
                    std::process::exit(0);
                }
                if let Some(id) = message.get("id") {
                    send(&outgoing, result_message(id, &json!({})));
                }
            }
            "session/prompt"
                if message.pointer("/params/sessionId").and_then(Value::as_str)
                    == Some(START_CHECK_SESSION) =>
            {
                send_init(&shared, &outgoing, START_CHECK_SESSION, "startCheckInit").await;
                if let Some(id) = message.get("id") {
                    send(
                        &outgoing,
                        result_message(id, &json!({"stopReason":"end_turn","usage":null})),
                    );
                }
            }
            "session/prompt" => {
                let prompted = shared.lock().await.session_id.clone();
                send_init(&shared, &outgoing, &prompted, "turnInit").await;
                let chosen = shared.lock().await.chosen_model.clone();
                let chosen = chosen.as_ref().and_then(Value::as_str).unwrap_or("");
                if let Some(used) = script["answeredBy"].get(chosen) {
                    send(&outgoing, answering_model_message(&prompted, used));
                }
                if let Some(error) = script["refusedTurns"].get(chosen)
                    && let Some(id) = message.get("id")
                {
                    send(&outgoing, error_message(id, error));
                } else if let Some(id) = message.get("id").cloned() {
                    start_prompt(
                        id,
                        Arc::clone(&shared),
                        outgoing.clone(),
                        cancel_tx.subscribe(),
                        Arc::clone(&log),
                    )
                    .await;
                }
            }
            "session/cancel" => {
                let _ = cancel_tx.send(());
            }
            _ => {
                if let Some(id) = message.get("id") {
                    send(
                        &outgoing,
                        error_message(id, &json!({"code":-32601,"message":"Method not found"})),
                    );
                }
            }
        }
    }
    drop(outgoing);
    match tokio::time::timeout(Duration::from_millis(100), writer).await {
        Ok(result) => result.map_err(FakeError::Task)??,
        Err(_) => std::process::exit(0),
    }
    Ok(())
}

fn close_request_count(log_path: &str, session_id: &str) -> FakeResult<usize> {
    Ok(std::fs::read_to_string(log_path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| {
            entry["type"] == "received"
                && entry["message"]["method"] == "session/close"
                && entry["message"]["params"]["sessionId"] == session_id
        })
        .count())
}

fn was_prompted(log_path: &str, session_id: &str) -> FakeResult<bool> {
    Ok(std::fs::read_to_string(log_path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|entry| {
            entry["type"] == "received"
                && entry["message"]["method"] == "session/prompt"
                && entry["message"]["params"]["sessionId"] == session_id
        }))
}

fn substitute_env_marker(value: &mut Value, marker: &str, replacement: &str) {
    match value {
        Value::String(text) if text == marker => *text = replacement.to_owned(),
        Value::Array(items) => {
            for item in items {
                substitute_env_marker(item, marker, replacement);
            }
        }
        Value::Object(object) => {
            for item in object.values_mut() {
                substitute_env_marker(item, marker, replacement);
            }
        }
        _ => {}
    }
}

fn initialize_response(id: &Value, script: &Value) -> Value {
    let init = script
        .get("initialize")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let load_session = init
        .get("loadSession")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut session_capabilities = json!({});
    if init.get("close").and_then(Value::as_bool).unwrap_or(true) {
        session_capabilities["close"] = json!({});
    }
    if init.get("delete").and_then(Value::as_bool).unwrap_or(false) {
        session_capabilities["delete"] = json!({});
    }
    let mut agent_capabilities = json!({
        "loadSession": load_session,
        "promptCapabilities": {"image":init.get("image").and_then(Value::as_bool).unwrap_or(false),"audio":false,"embeddedContext":false},
        "mcpCapabilities": {"http":init.get("mcpHttp").and_then(Value::as_bool).unwrap_or(true),"sse":false},
        "sessionCapabilities": session_capabilities,
    });
    if init
        .get("authStatus")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        agent_capabilities["auth"] = json!({"status":{}});
    }
    result_message(
        id,
        &json!({
            "protocolVersion": init.get("protocolVersion").cloned().unwrap_or_else(|| json!(1)),
            "agentCapabilities": agent_capabilities,
            "authMethods": init.get("authMethods").cloned().unwrap_or_else(|| json!([])),
            "agentInfo": init.get("agentInfo").cloned().unwrap_or_else(|| json!({"name":"fake-acp","title":"Fake ACP","version":"1.0"})),
            "_meta": init.get("_meta").cloned().unwrap_or(Value::Null),
        }),
    )
}

const START_CHECK_SESSION: &str = "start-check";

fn mode_option(mode: &Value) -> Value {
    json!({
        "id":"mode",
        "name":"Mode",
        "type":"select",
        "currentValue":mode,
        "options":[
            {"value":"default","name":"Manual"},
            {"value":"auto","name":"Auto"}
        ]
    })
}

fn is_start_check(message: &Value) -> bool {
    message
        .pointer("/params/_meta/claudeCode/options")
        .is_some_and(|options| {
            options.get("tools").is_some() && options.get("verbatimPrompts").is_none()
        })
}

async fn send_init(shared: &Shared, outgoing: &Outgoing, session_id: &str, override_key: &str) {
    let state = shared.lock().await;
    if !state.reports_init {
        return;
    }
    let tools = match &state.limited_tools {
        Some(tools) => json!(tools),
        None => json!(["Bash", "Read", "Write"]),
    };
    let scripted = state.script.get(override_key);
    if scripted == Some(&Value::Bool(false)) {
        return;
    }
    let model = state
        .script
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| options.iter().find(|option| option["id"] == "model"))
        .and_then(|option| option.get("currentValue"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut init = json!({
        "type":"system",
        "subtype":"init",
        "model":state.chosen_model.clone().unwrap_or(model),
        "permissionMode":state.mode_of(session_id),
        "tools":tools,
        "mcp_servers":[],
        "plugins":[],
    });
    if let Some(fields) = scripted.and_then(Value::as_object) {
        for (name, value) in fields {
            init[name] = value.clone();
        }
    }
    send(
        outgoing,
        json!({
            "jsonrpc":"2.0",
            "method":"_claude/sdkMessage",
            "params":{"sessionId":session_id,"message":init},
        }),
    );
}

async fn remember_session_request(shared: &Shared, message: &Value) {
    let mut state = shared.lock().await;
    state.limited_tools = message
        .pointer("/params/_meta/claudeCode/options/tools")
        .and_then(Value::as_array)
        .cloned();
    state.reports_init = message
        .pointer("/params/_meta/claudeCode/emitRawSDKMessages")
        .is_some();
    let limit = match &state.limited_tools {
        Some(tools) if tools.is_empty() => Some("none"),
        Some(_) => Some("readOnly"),
        None => None,
    };
    if let Some(turns) = limit.and_then(|limit| state.script["limitedTurns"].get(limit).cloned()) {
        state.script["turns"] = turns;
    }
    if let Some(servers) = message
        .pointer("/params/mcpServers")
        .and_then(Value::as_array)
    {
        state.mcp_servers = servers.clone();
    }
    if let Some(cwd) = message.pointer("/params/cwd").and_then(Value::as_str) {
        state.session_cwd = PathBuf::from(cwd);
    }
    state.session_hooks = message
        .pointer("/params/_meta/claudeCode/options/settings/hooks")
        .cloned()
        .unwrap_or(Value::Null);
}

async fn route_response(shared: &Shared, log: &Log, message: &Value) -> std::io::Result<()> {
    let Some(id) = message.get("id").and_then(Value::as_str).map(str::to_owned) else {
        return Ok(());
    };
    let reply = if let Some(result) = message.get("result") {
        result.clone()
    } else {
        json!({"error":message.get("error").cloned().unwrap_or(Value::Null)})
    };
    let reply_tx = shared.lock().await.permission_replies.remove(&id);
    if let Some(reply_tx) = reply_tx {
        append_log(
            log,
            &json!({"type":"permissionOutcome","id":id,"outcome":reply.get("outcome").cloned().unwrap_or(Value::Null)}),
        )?;
        let _ = reply_tx.send(reply);
    }
    Ok(())
}

async fn start_prompt(
    id: Value,
    shared: Shared,
    outgoing: Outgoing,
    cancel_rx: broadcast::Receiver<()>,
    log: Log,
) {
    let (index, steer_rx) = {
        let mut state = shared.lock().await;
        if let Some(waiter) = state.steer_waiter.take() {
            let _ = waiter.send(id);
            return;
        }
        let index = state.next_turn;
        state.next_turn += 1;
        let waits_for_steer = state
            .script
            .pointer(&format!("/turns/{index}/steps"))
            .and_then(Value::as_array)
            .is_some_and(|steps| {
                steps
                    .iter()
                    .any(|step| step.get("type").and_then(Value::as_str) == Some("waitForSteer"))
            });
        let rx = waits_for_steer.then(|| {
            let (tx, rx) = oneshot::channel();
            state.steer_waiter = Some(tx);
            rx
        });
        (index, rx)
    };
    tokio::spawn(run_reported(run_turn(
        vec![id],
        index,
        steer_rx,
        TurnDrive {
            shared,
            outgoing,
            cancel_rx,
            log,
        },
    )));
}

async fn run_turn(
    mut response_ids: Vec<Value>,
    index: usize,
    steer_rx: Option<oneshot::Receiver<Value>>,
    mut drive: TurnDrive,
) -> std::io::Result<()> {
    let (session_id, turn) = {
        let state = drive.shared.lock().await;
        (
            state.session_id.clone(),
            state.script.pointer(&format!("/turns/{index}")).cloned(),
        )
    };
    let Some(turn) = turn else {
        for id in response_ids {
            send(
                &drive.outgoing,
                error_message(&id, &json!({"code":-32603,"message":"no scripted turn"})),
            );
        }
        return Ok(());
    };
    let mut steer_rx = steer_rx;
    let step_result = match turn.get("steps").and_then(Value::as_array) {
        Some(steps) => {
            run_steps(
                steps,
                index,
                &mut response_ids,
                &mut steer_rx,
                &mut drive,
                &session_id,
            )
            .await
        }
        None => Ok(()),
    };
    if let Err(error) = step_result {
        let message = error.to_string();
        let _ = append_log(
            &drive.log,
            &json!({"type":"stepFailed","turn":index,"error":message}),
        );
        let _ = write_stderr(&format!("fake agent step failed: {message}"));
        for id in response_ids {
            send(
                &drive.outgoing,
                error_message(
                    &id,
                    &json!({"code":-32603,"message":format!("fake agent step failed: {message}")}),
                ),
            );
        }
        return Ok(());
    }
    let response = turn
        .get("response")
        .cloned()
        .unwrap_or_else(|| json!({"stopReason":"cancelled","usage":null}));
    let error = turn.get("error").cloned();
    append_log(&drive.log, &json!({"type":"turnEnd","index":index}))?;
    let exit_after = turn
        .get("exitAfterResponse")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let count = response_ids.len();
    for (position, id) in response_ids.into_iter().enumerate() {
        let message = match &error {
            Some(error) => error_message(&id, error),
            None => result_message(&id, &response),
        };
        if exit_after && position + 1 == count {
            send_and_wait(&drive.outgoing, message).await;
        } else {
            send(&drive.outgoing, message);
        }
    }
    if exit_after {
        append_log(&drive.log, &json!({"type":"exit"}))?;
        std::process::exit(2);
    }
    Ok(())
}

async fn run_steps(
    steps: &[Value],
    index: usize,
    response_ids: &mut Vec<Value>,
    steer_rx: &mut Option<oneshot::Receiver<Value>>,
    drive: &mut TurnDrive,
    session_id: &str,
) -> std::io::Result<()> {
    for (step_index, step) in steps.iter().enumerate() {
        if step.get("once").and_then(Value::as_bool) == Some(true) {
            let log_path = drive.shared.lock().await.log_path.clone();
            if once_logged(&log_path, index, step_index)? {
                continue;
            }
            append_log(
                &drive.log,
                &json!({"type":"once","turn":index,"step":step_index}),
            )?;
        }
        match step.get("type").and_then(Value::as_str).unwrap_or("") {
            "update" => {
                if let Some(update) = step.get("update") {
                    send(&drive.outgoing, update_message(session_id, update));
                }
            }
            "permission" => {
                let request_id = format!("fake-permission-{index}-{step_index}");
                ask_permission(&drive.shared, &drive.outgoing, session_id, request_id, step)
                    .await?;
            }
            "waitForCancel" => {
                if tokio::time::timeout(STEP_TIMEOUT, drive.cancel_rx.recv())
                    .await
                    .is_err()
                {
                    return Err(step_timeout("waitForCancel"));
                }
            }
            "waitForSteer" => {
                if let Some(rx) = steer_rx.take() {
                    match tokio::time::timeout(STEP_TIMEOUT, rx).await {
                        Err(_) => return Err(step_timeout("waitForSteer")),
                        Ok(Ok(id)) => response_ids.push(id),
                        Ok(Err(_)) => {}
                    }
                }
            }
            "waitForFile" => {
                let path = PathBuf::from(step.get("path").and_then(Value::as_str).unwrap_or(""));
                let appears = async {
                    while !path.exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                };
                if tokio::time::timeout(STEP_TIMEOUT, appears).await.is_err() {
                    return Err(step_timeout("waitForFile"));
                }
            }
            "answeringModel" => {
                send(
                    &drive.outgoing,
                    answering_model_message(session_id, &step["model"]),
                );
            }
            "sleepMs" => {
                let ms = step.get("ms").and_then(Value::as_u64).unwrap_or(0);
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            "writeFile" => {
                let session_cwd = drive.shared.lock().await.session_cwd.clone();
                let cwd = step
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or(session_cwd);
                let relative = step
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let path = cwd.join(&relative);
                let contents = step
                    .get("contents")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                tokio::fs::write(&path, contents).await?;
                append_log(
                    &drive.log,
                    &json!({"type":"wroteFile","path":path.to_string_lossy()}),
                )?;
            }
            "run" => {
                let session_cwd = drive.shared.lock().await.session_cwd.clone();
                let cwd = step
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or(session_cwd);
                let program = step
                    .get("program")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let args = step
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|args| {
                        args.iter()
                            .filter_map(|arg| arg.as_str().map(str::to_owned))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let command = std::iter::once(program.clone())
                    .chain(args.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" ");
                let output = tokio::time::timeout(
                    STEP_TIMEOUT,
                    tokio::process::Command::new(&program)
                        .args(&args)
                        .current_dir(cwd)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .kill_on_drop(true)
                        .output(),
                )
                .await
                .map_err(|_elapsed| {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!(
                            "run step `{command}` timed out after {}s",
                            STEP_TIMEOUT.as_secs()
                        ),
                    )
                })?
                .map_err(|error| {
                    std::io::Error::new(
                        error.kind(),
                        format!("run step `{command}` failed: {error}"),
                    )
                })?;
                append_log(
                    &drive.log,
                    &json!({
                        "type":"runResult",
                        "program":program,
                        "args":args,
                        "status":output.status.code(),
                        "stdout":String::from_utf8_lossy(&output.stdout),
                        "stderr":String::from_utf8_lossy(&output.stderr),
                    }),
                )?;
            }
            "mcpCall" => {
                let tool = step
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if let Some(permission) = step.get("permission") {
                    let request_id = format!("fake-permission-{index}-{step_index}");
                    let reply = ask_permission(
                        &drive.shared,
                        &drive.outgoing,
                        session_id,
                        request_id,
                        permission,
                    )
                    .await?;
                    if !allows(permission, &reply) {
                        append_log(&drive.log, &json!({"type":"mcpRejected","tool":tool}))?;
                        continue;
                    }
                }
                let output = tokio::time::timeout(STEP_TIMEOUT, run_mcp_call(&drive.shared, step))
                    .await
                    .map_err(|_elapsed| step_timeout("mcpCall"))?;
                append_log(
                    &drive.log,
                    &json!({"type":"mcpResult","tool":tool,"result":output.result}),
                )?;
                if let Some(save_as) = step.get("saveAs").and_then(Value::as_str) {
                    drive
                        .shared
                        .lock()
                        .await
                        .saved
                        .insert(save_as.to_owned(), output.structured);
                }
            }
            "shellHook" => {
                let statuses =
                    tokio::time::timeout(STEP_TIMEOUT, run_shell_hook(&drive.shared, step))
                        .await
                        .map_err(|_elapsed| step_timeout("shellHook"))?
                        .map_err(std::io::Error::other)?;
                append_log(&drive.log, &json!({"type":"shellHook","statuses":statuses}))?;
            }
            "exit" => {
                let once = step.get("once").and_then(Value::as_bool) == Some(true);
                let log_path = drive.shared.lock().await.log_path.clone();
                if !once || !log_has_exit(&log_path)? {
                    append_log(&drive.log, &json!({"type":"exit"}))?;
                    std::process::exit(2);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn step_timeout(step: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        format!("step `{step}` timed out after {}s", STEP_TIMEOUT.as_secs()),
    )
}

async fn ask_permission(
    shared: &Shared,
    outgoing: &Outgoing,
    session_id: &str,
    request_id: String,
    request: &Value,
) -> std::io::Result<Value> {
    let (reply_tx, reply_rx) = oneshot::channel();
    shared
        .lock()
        .await
        .permission_replies
        .insert(request_id.clone(), reply_tx);
    send(
        outgoing,
        json!({
            "jsonrpc":"2.0",
            "id":request_id,
            "method":"session/request_permission",
            "params":{
                "sessionId":session_id,
                "toolCall":request.get("toolCall").cloned().unwrap_or_else(|| json!({})),
                "options":request.get("options").cloned().unwrap_or_else(|| json!([])),
            }
        }),
    );
    match tokio::time::timeout(STEP_TIMEOUT, reply_rx).await {
        Err(_) => Err(step_timeout("permission")),
        Ok(reply) => Ok(reply.unwrap_or(Value::Null)),
    }
}

fn allows(request: &Value, reply: &Value) -> bool {
    let Some(chosen) = reply.pointer("/outcome/optionId").and_then(Value::as_str) else {
        return false;
    };
    request
        .get("options")
        .and_then(Value::as_array)
        .is_some_and(|options| {
            options.iter().any(|option| {
                option.get("optionId").and_then(Value::as_str) == Some(chosen)
                    && option
                        .get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.starts_with("allow"))
            })
        })
}

struct McpCallOutput {
    result: Value,
    structured: Value,
}

struct McpServerParts {
    name: String,
    url: String,
    headers: Vec<(String, String)>,
}

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, wanted: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    }
}

async fn run_mcp_call(shared: &Shared, step: &Value) -> McpCallOutput {
    let tool = step
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let mut arguments = step.get("arguments").cloned().unwrap_or_else(|| json!({}));
    let (server, substituted) = {
        let state = shared.lock().await;
        (
            select_mcp_server(&state, step.get("server").and_then(Value::as_str)),
            substitute_templates(&arguments, &state.saved),
        )
    };
    arguments = substituted;
    let Some(server) = server else {
        return mcp_failure("no matching MCP server");
    };
    if let Err(message) = initialize_mcp_server(shared, &server).await {
        return mcp_failure(&message);
    }
    let (session_id, request_id) = {
        let mut state = shared.lock().await;
        let Some(client) = state.mcp_clients.get_mut(&server.name) else {
            return mcp_failure("the MCP client is not initialized");
        };
        let id = client.next_id;
        client.next_id += 1;
        (client.session_id.clone(), id)
    };
    let body = json!({
        "jsonrpc":"2.0",
        "id":request_id,
        "method":"tools/call",
        "params":{"name":tool,"arguments":arguments},
    });
    match post_mcp(&server, session_id.as_deref(), true, &body).await {
        Ok(response) if (200..300).contains(&response.status) => {
            match serde_json::from_slice::<Value>(&response.body) {
                Ok(reply) => {
                    let (result, structured) = if let Some(result) = reply.get("result") {
                        (
                            result.clone(),
                            result
                                .get("structuredContent")
                                .cloned()
                                .unwrap_or(Value::Null),
                        )
                    } else {
                        (
                            reply.get("error").cloned().unwrap_or(Value::Null),
                            Value::Null,
                        )
                    };
                    McpCallOutput { result, structured }
                }
                Err(error) => mcp_failure(&format!("invalid MCP response JSON: {error}")),
            }
        }
        Ok(response) => mcp_failure(&format!(
            "MCP HTTP status {}: {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        )),
        Err(message) => mcp_failure(&message),
    }
}

async fn run_shell_hook(shared: &Shared, step: &Value) -> Result<Vec<u16>, String> {
    let (hooks, session_cwd, session_id) = {
        let state = shared.lock().await;
        (
            state.session_hooks.clone(),
            state.session_cwd.clone(),
            state.session_id.clone(),
        )
    };
    let folder = step.get("cwd").and_then(Value::as_str).unwrap_or("");
    let body = json!({
        "session_id":session_id,
        "cwd":session_cwd.join(folder),
        "hook_event_name":"PreToolUse",
        "permission_mode":"default",
        "tool_name":"Bash",
        "tool_input":step.get("toolInput").cloned().unwrap_or_else(|| json!({})),
        "tool_use_id":step.get("toolUseId").cloned().unwrap_or(Value::Null),
    });
    let mut statuses = Vec::new();
    for group in hooks["PreToolUse"].as_array().into_iter().flatten() {
        if group["matcher"] != "Bash" {
            continue;
        }
        for hook in group["hooks"].as_array().into_iter().flatten() {
            let (Some("http"), Some(url)) = (hook["type"].as_str(), hook["url"].as_str()) else {
                continue;
            };
            let headers = hook["headers"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect::<Vec<_>>();
            statuses.push(post_json(url, &headers, &body).await?.status);
        }
    }
    Ok(statuses)
}

fn mcp_failure(message: &str) -> McpCallOutput {
    McpCallOutput {
        result: json!({"code":-32603,"message":message}),
        structured: Value::Null,
    }
}

fn select_mcp_server(state: &State, wanted: Option<&str>) -> Option<McpServerParts> {
    let server = state.mcp_servers.iter().find(|server| {
        if server
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "http")
        {
            return false;
        }
        match wanted {
            Some(wanted) => server.get("name").and_then(Value::as_str) == Some(wanted),
            None => true,
        }
    })?;
    let name = server.get("name").and_then(Value::as_str)?.to_owned();
    let url = server.get("url").and_then(Value::as_str)?.to_owned();
    let headers = server
        .get("headers")
        .and_then(Value::as_array)
        .map(|headers| {
            headers
                .iter()
                .filter_map(|header| {
                    Some((
                        header.get("name").and_then(Value::as_str)?.to_owned(),
                        header.get("value").and_then(Value::as_str)?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(McpServerParts { name, url, headers })
}

async fn initialize_mcp_server(shared: &Shared, server: &McpServerParts) -> Result<(), String> {
    if shared
        .lock()
        .await
        .mcp_clients
        .get(&server.name)
        .is_some_and(|client| client.initialized)
    {
        return Ok(());
    }
    let initialize = json!({
        "jsonrpc":"2.0",
        "id":1,
        "method":"initialize",
        "params":{
            "protocolVersion":"2025-03-26",
            "capabilities":{},
            "clientInfo":{"name":"crewdeck-fake-acp-agent","version":"1.0"},
        },
    });
    let response = post_mcp(server, None, false, &initialize).await?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "MCP initialize HTTP status {}: {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        ));
    }
    let reply: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("invalid MCP initialize JSON: {error}"))?;
    if let Some(error) = reply.get("error") {
        return Err(format!("MCP initialize failed: {error}"));
    }
    let session_id = response.header("mcp-session-id").map(str::to_owned);
    {
        let mut state = shared.lock().await;
        state.mcp_clients.insert(
            server.name.clone(),
            McpClientState {
                session_id,
                initialized: true,
                next_id: 2,
            },
        );
    }
    let initialized = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    let session_id = shared
        .lock()
        .await
        .mcp_clients
        .get(&server.name)
        .and_then(|client| client.session_id.clone());
    let response = post_mcp(server, session_id.as_deref(), true, &initialized).await?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "MCP initialized notification HTTP status {}",
            response.status
        ));
    }
    Ok(())
}

async fn post_mcp(
    server: &McpServerParts,
    session_id: Option<&str>,
    post_initialize: bool,
    body: &Value,
) -> Result<HttpResponse, String> {
    let mut headers = server.headers.clone();
    if let Some(session_id) = session_id {
        headers.push(("mcp-session-id".to_owned(), session_id.to_owned()));
    }
    if post_initialize {
        headers.push(("MCP-Protocol-Version".to_owned(), "2025-03-26".to_owned()));
    }
    post_json(&server.url, &headers, body).await
}

async fn post_json(
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<HttpResponse, String> {
    let (authority, host, port, path) = parse_http_url(url)?;
    let payload =
        serde_json::to_vec(body).map_err(|error| format!("MCP request JSON failed: {error}"))?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|error| format!("MCP connect failed: {error}"))?;
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        payload.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("MCP write failed: {error}"))?;
    stream
        .write_all(&payload)
        .await
        .map_err(|error| format!("MCP write failed: {error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .map_err(|error| format!("MCP read failed: {error}"))?;
    parse_http_response(&response)
}

fn parse_http_url(url: &str) -> Result<(String, String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "only loopback http MCP URLs are supported".to_owned())?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            let port = port
                .parse::<u16>()
                .map_err(|error| format!("invalid MCP URL port: {error}"))?;
            (host.to_owned(), port)
        }
        _ => (authority.to_owned(), 80),
    };
    if host.is_empty() {
        return Err("the MCP URL has no host".to_owned());
    }
    let path = if path.is_empty() {
        "/".to_owned()
    } else {
        format!("/{path}")
    };
    Ok((authority.to_owned(), host, port, path))
}

fn parse_http_response(bytes: &[u8]) -> Result<HttpResponse, String> {
    let Some(header_end) = find_header_end(bytes) else {
        return Err("the MCP response has no header end".to_owned());
    };
    let header_text = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
    let mut lines = header_text.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|part| part.parse::<u16>().ok())
        .ok_or_else(|| format!("invalid MCP response status line `{status_line}`"))?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    let body = &bytes[header_end + 4..];
    let body = if headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked")
    }) {
        decode_chunked(body)?
    } else if let Some(length) = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
    {
        body.get(..length).unwrap_or(body).to_vec()
    } else {
        body.to_vec()
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn decode_chunked(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoded = Vec::new();
    let mut position = 0;
    loop {
        let Some(line_end) = bytes[position..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .map(|index| position + index)
        else {
            return Err("a chunked MCP response ended inside a size line".to_owned());
        };
        let size_text = std::str::from_utf8(&bytes[position..line_end])
            .map_err(|error| format!("invalid chunk size: {error}"))?;
        let size_text = size_text.split(';').next().unwrap_or(size_text);
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|error| format!("invalid chunk size `{size_text}`: {error}"))?;
        position = line_end + 2;
        if size == 0 {
            return Ok(decoded);
        }
        let end = position + size;
        if end > bytes.len() {
            return Err("a chunked MCP response ended inside a chunk".to_owned());
        }
        decoded.extend_from_slice(&bytes[position..end]);
        position = end;
        if bytes.get(position..position + 2) != Some(b"\r\n") {
            return Err("a chunked MCP response is missing a chunk ending".to_owned());
        }
        position += 2;
    }
}

fn substitute_templates(value: &Value, saved: &HashMap<String, Value>) -> Value {
    match value {
        Value::String(text) => {
            let Some(path) = template_path(text) else {
                return value.clone();
            };
            lookup_path(saved, &path)
                .cloned()
                .unwrap_or_else(|| value.clone())
        }
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| substitute_templates(value, saved))
                .collect(),
        ),
        Value::Object(values) => Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), substitute_templates(value, saved)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn template_path(text: &str) -> Option<Vec<&str>> {
    let inner = text.strip_prefix("{{")?.strip_suffix("}}")?;
    let path: Vec<&str> = inner.split('.').collect();
    if path.iter().any(|part| part.is_empty()) {
        None
    } else {
        Some(path)
    }
}

fn lookup_path<'a>(saved: &'a HashMap<String, Value>, path: &[&str]) -> Option<&'a Value> {
    let (name, parts) = path.split_first()?;
    let mut value = saved.get(*name)?;
    for part in parts {
        value = if let Ok(index) = part.parse::<usize>() {
            value.get(index)?
        } else {
            value.get(*part)?
        };
    }
    Some(value)
}

fn once_logged(log_path: &str, turn: usize, step: usize) -> std::io::Result<bool> {
    Ok(std::fs::read_to_string(log_path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|entry| entry["type"] == "once" && entry["turn"] == turn && entry["step"] == step))
}

fn log_has_exit(log_path: &str) -> std::io::Result<bool> {
    Ok(std::fs::read_to_string(log_path)?
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .any(|entry| entry["type"] == "exit"))
}

fn selected_config_options(script: &Value, message: &Value) -> Value {
    let mut options = script
        .get("configOptions")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let reject_unlisted = script
        .get("rejectUnlistedConfigValues")
        .and_then(Value::as_bool)
        == Some(true);
    let config_id = message.pointer("/params/configId").cloned();
    let value = message.pointer("/params/value").cloned();
    if let (Some(config_id), Some(value), Some(options)) =
        (config_id, value, options.as_array_mut())
    {
        for option in options {
            if option.get("id") == Some(&config_id) {
                let listed = !reject_unlisted
                    || option
                        .get("options")
                        .and_then(Value::as_array)
                        .is_none_or(|choices| {
                            choices.iter().any(|choice| {
                                choice.get("value") == Some(&value)
                                    || choice.get("options").and_then(Value::as_array).is_some_and(
                                        |grouped| {
                                            grouped
                                                .iter()
                                                .any(|entry| entry.get("value") == Some(&value))
                                        },
                                    )
                            })
                        });
                if listed {
                    option["currentValue"] = value.clone();
                }
            }
        }
    }
    options
}

fn update_message(session_id: &str, update: &Value) -> Value {
    json!({
        "jsonrpc":"2.0",
        "method":"session/update",
        "params":{"sessionId":session_id,"update":update},
    })
}

fn result_message(id: &Value, result: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn answering_model_message(session_id: &str, model: &Value) -> Value {
    json!({
        "jsonrpc":"2.0",
        "method":"_claude/sdkMessage",
        "params":{"sessionId":session_id,"message":{
            "type":"assistant",
            "parent_tool_use_id":null,
            "message":{"model":model},
        }},
    })
}

fn error_message(id: &Value, error: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":error})
}

fn send(outgoing: &Outgoing, message: Value) {
    let _ = outgoing.send((message, None));
}

async fn send_and_wait(outgoing: &Outgoing, message: Value) {
    let (tx, rx) = oneshot::channel();
    if outgoing.send((message, Some(tx))).is_ok() {
        let _ = rx.await;
    }
}

async fn run_reported(result: impl Future<Output = std::io::Result<()>> + Send) {
    if let Err(error) = result.await {
        let _ = write_stderr(&format!("fake agent task failed: {error}"));
    }
}

fn write_stderr(text: &str) -> std::io::Result<()> {
    let mut stderr = std::io::stderr().lock();
    writeln!(stderr, "{text}")?;
    stderr.flush()
}

fn append_log(log: &Log, value: &Value) -> std::io::Result<()> {
    let mut file = log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    file.write_all(format!("{value}\n").as_bytes())?;
    file.flush()
}

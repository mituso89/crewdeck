use std::collections::HashMap;
use std::future::Future;
use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

struct State {
    script: Value,
    session_id: String,
    next_turn: usize,
    permission_replies: HashMap<String, oneshot::Sender<Value>>,
    steer_waiter: Option<oneshot::Sender<Value>>,
}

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

#[tokio::main]
async fn main() -> FakeResult<()> {
    let argv: Vec<String> = std::env::args().collect();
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
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY")
        && !key.is_empty()
    {
        substitute_env_marker(&mut script, "$ANTHROPIC_API_KEY", &key);
    }
    let mut log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let config = argv
        .windows(2)
        .find(|pair| pair[0] == "--config")
        .map(|pair| std::fs::read_to_string(&pair[1]))
        .transpose()?;
    writeln!(
        &mut log_file,
        "{}",
        json!({
            "type":"start",
            "pid":std::process::id(),
            "argv":argv,
            "config":config,
            "env":{
                "ANTHROPIC_API_KEY":std::env::var("ANTHROPIC_API_KEY").ok(),
                "ANTHROPIC_AUTH_TOKEN":std::env::var("ANTHROPIC_AUTH_TOKEN").ok(),
            }
        }),
    )?;
    log_file.flush()?;
    let log = Arc::new(Mutex::new(log_file));
    let session_id = script
        .pointer("/sessionNew/sessionId")
        .and_then(Value::as_str)
        .unwrap_or("fake-session")
        .to_owned();
    let shared = Arc::new(tokio::sync::Mutex::new(State {
        script: script.clone(),
        session_id: session_id.clone(),
        next_turn: 0,
        permission_replies: HashMap::new(),
        steer_waiter: None,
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
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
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
            "session/new" => {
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
                if let Some(id) = message.get("id") {
                    send(&outgoing, result_message(id, &json!({})));
                }
            }
            "session/set_config_option" => {
                if let Some(id) = message.get("id") {
                    send(
                        &outgoing,
                        result_message(
                            id,
                            &json!({"configOptions":selected_config_options(&script, &message)}),
                        ),
                    );
                }
            }
            "session/delete" => {
                if let Some(id) = message.get("id") {
                    send(&outgoing, result_message(id, &json!({})));
                }
            }
            "session/close" => {
                if let Some(id) = message.get("id") {
                    send(&outgoing, result_message(id, &json!({})));
                }
            }
            "session/prompt" => {
                if let Some(id) = message.get("id").cloned() {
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
    writer.await.map_err(FakeError::Task)??;
    Ok(())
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
        "promptCapabilities": {"image":false,"audio":false,"embeddedContext":false},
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
    drive: TurnDrive,
) -> std::io::Result<()> {
    let TurnDrive {
        shared,
        outgoing,
        mut cancel_rx,
        log,
    } = drive;
    let (session_id, turn) = {
        let state = shared.lock().await;
        (
            state.session_id.clone(),
            state.script.pointer(&format!("/turns/{index}")).cloned(),
        )
    };
    let Some(turn) = turn else {
        for id in response_ids {
            send(
                &outgoing,
                error_message(&id, &json!({"code":-32603,"message":"no scripted turn"})),
            );
        }
        return Ok(());
    };
    let mut steer_rx = steer_rx;
    if let Some(steps) = turn.get("steps").and_then(Value::as_array) {
        for (step_index, step) in steps.iter().enumerate() {
            match step.get("type").and_then(Value::as_str).unwrap_or("") {
                "update" => {
                    if let Some(update) = step.get("update") {
                        send(&outgoing, update_message(&session_id, update));
                    }
                }
                "permission" => {
                    let request_id = format!("fake-permission-{index}-{step_index}");
                    let (reply_tx, reply_rx) = oneshot::channel();
                    shared
                        .lock()
                        .await
                        .permission_replies
                        .insert(request_id.clone(), reply_tx);
                    send(
                        &outgoing,
                        json!({
                            "jsonrpc":"2.0",
                            "id":request_id,
                            "method":"session/request_permission",
                            "params":{
                                "sessionId":session_id,
                                "toolCall":step.get("toolCall").cloned().unwrap_or_else(|| json!({})),
                                "options":step.get("options").cloned().unwrap_or_else(|| json!([])),
                            }
                        }),
                    );
                    let _ = reply_rx.await;
                }
                "waitForCancel" => {
                    let _ = cancel_rx.recv().await;
                }
                "waitForSteer" => {
                    if let Some(rx) = steer_rx.take()
                        && let Ok(id) = rx.await
                    {
                        response_ids.push(id);
                    }
                }
                "sleepMs" => {
                    let ms = step.get("ms").and_then(Value::as_u64).unwrap_or(0);
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                }
                "exit" => {
                    append_log(&log, &json!({"type":"exit"}))?;
                    std::process::exit(2);
                }
                _ => {}
            }
        }
    }
    let response = turn
        .get("response")
        .cloned()
        .unwrap_or_else(|| json!({"stopReason":"cancelled","usage":null}));
    let error = turn.get("error").cloned();
    append_log(&log, &json!({"type":"turnEnd","index":index}))?;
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
            send_and_wait(&outgoing, message).await;
        } else {
            send(&outgoing, message);
        }
    }
    if exit_after {
        append_log(&log, &json!({"type":"exit"}))?;
        std::process::exit(2);
    }
    Ok(())
}

fn selected_config_options(script: &Value, message: &Value) -> Value {
    let mut options = script
        .get("configOptions")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let config_id = message.pointer("/params/configId").cloned();
    let value = message.pointer("/params/value").cloned();
    if let (Some(config_id), Some(value), Some(options)) =
        (config_id, value, options.as_array_mut())
    {
        for option in options {
            if option.get("id") == Some(&config_id) {
                option["currentValue"] = value.clone();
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
    writeln!(file, "{value}")?;
    file.flush()
}

#![expect(
    clippy::expect_used,
    reason = "scripted test fixture: a missing script or unwritable log must stop the fake agent at once"
)]

use std::collections::HashMap;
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

#[tokio::main]
async fn main() {
    let script_path = std::env::var("CREWDECK_FAKE_ACP_SCRIPT").expect("script env");
    let log_path = std::env::var("CREWDECK_FAKE_ACP_LOG").expect("log env");
    let script: Value =
        serde_json::from_str(&std::fs::read_to_string(script_path).expect("read script"))
            .expect("parse script");
    let mut log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("open log");
    let argv: Vec<String> = std::env::args().collect();
    let config = argv
        .windows(2)
        .find(|pair| pair[0] == "--config")
        .and_then(|pair| std::fs::read_to_string(&pair[1]).ok());
    writeln!(
        &mut log_file,
        "{}",
        json!({"type":"start","pid":std::process::id(),"argv":argv,"config":config}),
    )
    .expect("log start");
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
    let (outgoing, mut outgoing_rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = outgoing_rx.recv().await {
            let line = serde_json::to_string(&message).expect("encode outgoing");
            if stdout
                .write_all(format!("{line}\n").as_bytes())
                .await
                .is_err()
            {
                break;
            }
            let _ = stdout.flush().await;
        }
    });
    let (cancel_tx, _) = broadcast::channel::<()>(16);
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        append_log(
            &log,
            &json!({"type":"received","message":serde_json::from_str::<Value>(&line).unwrap_or(Value::Null)}),
        );
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method").is_none() {
            route_response(&shared, &log, &message).await;
            continue;
        }
        let method = message["method"].as_str().unwrap_or("");
        match method {
            "initialize" => {
                if script.pointer("/initialize/exit").and_then(Value::as_bool) == Some(true) {
                    append_log(&log, &json!({"type":"exit"}));
                    std::process::exit(2);
                }
                if let Some(id) = message.get("id") {
                    send(&outgoing, initialize_response(id, &script));
                }
            }
            "session/new" => {
                if let Some(id) = message.get("id") {
                    let response = match script.pointer("/sessionNew/error") {
                        Some(error) => error_message(id, error),
                        None => result_message(
                            id,
                            &json!({"sessionId":session_id,"modes":script.get("modes").cloned().unwrap_or(Value::Null)}),
                        ),
                    };
                    send(&outgoing, response);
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
                    } else {
                        if let Some(updates) = script
                            .pointer("/sessionLoad/updates")
                            .and_then(Value::as_array)
                        {
                            for update in updates {
                                send(&outgoing, update_message(&loaded_session, update));
                            }
                        }
                        send(&outgoing, result_message(id, &json!({})));
                    }
                }
            }
            "session/set_mode" => {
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
    let _ = writer.await;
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
    result_message(
        id,
        &json!({
            "protocolVersion": init.get("protocolVersion").cloned().unwrap_or_else(|| json!(1)),
            "agentCapabilities": {
                "loadSession": load_session,
                "promptCapabilities": {"image":false,"audio":false,"embeddedContext":false},
                "mcpCapabilities": {"http":false,"sse":false},
                "sessionCapabilities": session_capabilities,
            },
            "authMethods": init.get("authMethods").cloned().unwrap_or_else(|| json!([])),
            "agentInfo": init.get("agentInfo").cloned().unwrap_or_else(|| json!({"name":"fake-acp","title":"Fake ACP","version":"1.0"})),
            "_meta": init.get("_meta").cloned().unwrap_or(Value::Null),
        }),
    )
}

async fn route_response(shared: &Shared, log: &Log, message: &Value) {
    let Some(id) = message.get("id").and_then(Value::as_str).map(str::to_owned) else {
        return;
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
        );
        let _ = reply_tx.send(reply);
    }
}

async fn start_prompt(
    id: Value,
    shared: Shared,
    outgoing: mpsc::UnboundedSender<Value>,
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
    tokio::spawn(run_turn(
        vec![id],
        index,
        steer_rx,
        shared,
        outgoing,
        cancel_rx,
        log,
    ));
}

async fn run_turn(
    mut response_ids: Vec<Value>,
    index: usize,
    steer_rx: Option<oneshot::Receiver<Value>>,
    shared: Shared,
    outgoing: mpsc::UnboundedSender<Value>,
    mut cancel_rx: broadcast::Receiver<()>,
    log: Log,
) {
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
        return;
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
                    append_log(&log, &json!({"type":"exit"}));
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
    for id in response_ids {
        let message = match &error {
            Some(error) => error_message(&id, error),
            None => result_message(&id, &response),
        };
        send(&outgoing, message);
    }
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

fn send(outgoing: &mpsc::UnboundedSender<Value>, message: Value) {
    let _ = outgoing.send(message);
}

fn append_log(log: &Log, value: &Value) {
    let mut file = log.lock().expect("log lock poisoned");
    writeln!(file, "{value}").expect("write log");
    file.flush().expect("flush log");
}

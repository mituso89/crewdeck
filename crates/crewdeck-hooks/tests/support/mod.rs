use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crewdeck_hooks::{HookDriver, SigningKey, signing_key_link, start_hooks};
use crewdeck_store::{NewAgentSession, NewHook, Store};
use crewdeck_types::{
    AgentKind, AgentSession, AgentSessionId, Clock, Hook, HookEvent, HookKind, HookRun, KeyAnswer,
    KeyLink, KeyRefusal, KeySource, ManualClock, Project, SecretText, SessionRole, Task,
    WorkerLocation,
};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

pub const START_MS: i64 = 1_798_383_845_000;

#[derive(Default)]
pub struct Keys(Mutex<HashMap<KeyLink, SecretText>>);

impl Keys {
    pub fn save(&self, link: KeyLink, value: SecretText) {
        self.0.lock().expect("keys").insert(link, value);
    }
}

impl KeySource for Keys {
    fn key<'a>(&'a self, link: &'a KeyLink) -> KeyAnswer<'a> {
        Box::pin(async move {
            let known = self.0.lock().expect("keys").get(link).cloned();
            known.ok_or_else(|| KeyRefusal::Missing(link.clone()))
        })
    }
}

#[derive(Debug)]
pub struct Received {
    pub path: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Received {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("a JSON body")
    }
}

pub struct Service {
    pub address: String,
    received: mpsc::UnboundedReceiver<Received>,
}

impl Service {
    pub async fn answering(answers: &[&str]) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("bind");
        let port = listener.local_addr().expect("address").port();
        let (sent, received) = mpsc::unbounded_channel();
        let mut answers = answers
            .iter()
            .map(|answer| (*answer).to_owned())
            .collect::<VecDeque<_>>();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let answer = answers.pop_front().unwrap_or_else(|| "200 OK".to_owned());
                if sent.send(receive(stream, &answer).await).is_err() {
                    break;
                }
            }
        });
        Self {
            address: format!("http://127.0.0.1:{port}/hooks/top-secret"),
            received,
        }
    }

    pub async fn next(&mut self) -> Received {
        tokio::time::timeout(Duration::from_secs(20), self.received.recv())
            .await
            .expect("a message in time")
            .expect("the service is up")
    }

    pub fn nothing_more(&mut self) {
        assert!(self.received.try_recv().is_err());
    }
}

async fn receive(stream: TcpStream, answer: &str) -> Received {
    let mut stream = BufReader::new(stream);
    let mut first = String::new();
    stream.read_line(&mut first).await.expect("request line");
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        stream.read_line(&mut line).await.expect("header");
        let Some((name, value)) = line.trim_end().split_once(": ") else {
            break;
        };
        headers.insert(name.to_lowercase(), value.to_owned());
    }
    let length = headers["content-length"].parse().expect("length");
    let mut body = vec![0; length];
    stream.read_exact(&mut body).await.expect("body");
    let answer = format!("HTTP/1.1 {answer}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    stream.write_all(answer.as_bytes()).await.expect("answer");
    Received {
        path: first.split(' ').nth(1).expect("path").to_owned(),
        headers,
        body: String::from_utf8(body).expect("text"),
    }
}

pub struct Fixture {
    pub dir: tempfile::TempDir,
    pub store: Arc<Store>,
    pub clock: ManualClock,
    pub keys: Arc<Keys>,
    pub project: Project,
    pub task: Task,
}

#[derive(Debug)]
struct WatchedClock {
    clock: ManualClock,
    waits: mpsc::UnboundedSender<i64>,
}

impl Clock for WatchedClock {
    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    fn sleep_until(&self, at_ms: i64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let _ = self.waits.send(at_ms);
        self.clock.sleep_until(at_ms)
    }
}

impl Fixture {
    pub async fn new() -> Self {
        let clock = ManualClock::new(START_MS);
        Self::on_clock(clock.clone(), Arc::new(clock)).await
    }

    pub async fn with_waits() -> (Self, mpsc::UnboundedReceiver<i64>) {
        let clock = ManualClock::new(START_MS);
        let (waits, asked) = mpsc::unbounded_channel();
        let watched = WatchedClock {
            clock: clock.clone(),
            waits,
        };
        (Self::on_clock(clock, Arc::new(watched)).await, asked)
    }

    async fn on_clock(clock: ManualClock, store_clock: Arc<dyn Clock>) -> Self {
        let dir = tempfile::tempdir().expect("folder");
        let repo = dir.path().join("free-qr");
        std::fs::create_dir_all(&repo).expect("repo");
        let path = dir.path().join("data").join("crewdeck.db");
        std::fs::create_dir_all(path.parent().expect("data")).expect("data");
        let store = Arc::new(Store::open_with_clock(path, store_clock).expect("store"));
        let project = store
            .writer()
            .create_project("free qr", repo.to_string_lossy().into_owned())
            .await
            .expect("project");
        let task = store
            .writer()
            .create_task(project.id, "Add dark mode", "the secret brief")
            .await
            .expect("task");
        Self {
            dir,
            store,
            clock,
            keys: Arc::default(),
            project,
            task,
        }
    }

    pub fn data_dir(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub fn change_database(&self, sql: &str) {
        rusqlite::Connection::open(self.data_dir().join("crewdeck.db"))
            .and_then(|database| database.execute_batch(sql))
            .expect("database change");
    }

    pub async fn all_events_read(&self) {
        let mut changes = self.store.subscribe_changes();
        tokio::time::timeout(Duration::from_secs(20), async {
            while !self
                .store
                .reader()
                .and_then(|reader| reader.hooks_behind())
                .expect("hooks")
                .is_empty()
            {
                changes.changed().await.expect("the store is open");
            }
        })
        .await
        .expect("the events in time");
    }

    pub fn driver(&self) -> HookDriver {
        let keys: Arc<dyn KeySource> = Arc::clone(&self.keys) as _;
        start_hooks(Arc::clone(&self.store), keys, &self.data_dir())
    }

    pub async fn webhook(&self, kind: HookKind, events: &[HookEvent], address: &str) -> Hook {
        let link = KeyLink {
            service: "Webhook".to_owned(),
            name: kind.to_string(),
        };
        self.keys
            .save(link.clone(), SecretText::new(address.to_owned()));
        let key = SigningKey::generate().expect("key").to_secret_text();
        self.keys.save(signing_key_link(&link), key);
        self.add(NewHook {
            name: kind.to_string(),
            project_id: None,
            kind,
            events: events.to_vec(),
            command: None,
            key: Some(link),
        })
        .await
    }

    pub async fn program(&self, kind: HookKind, events: &[HookEvent], command: &[&str]) -> Hook {
        self.add(NewHook {
            name: format!("my {kind}"),
            project_id: None,
            kind,
            events: events.to_vec(),
            command: Some(command.iter().map(|part| (*part).to_owned()).collect()),
            key: None,
        })
        .await
    }

    async fn add(&self, new: NewHook) -> Hook {
        self.store.writer().add_hook(new).await.expect("hook")
    }

    pub async fn start_session(&self, role: SessionRole) -> AgentSession {
        let id = AgentSessionId::new();
        self.store
            .writer()
            .record_session(
                NewAgentSession {
                    id,
                    task_id: self.task.id,
                    agent: AgentKind::Devin,
                    model: Some("swe-2".to_owned()),
                    mode: None,
                    acp_session_id: format!("acp-{id}"),
                    worktree_path: None,
                    role,
                    worker_location: WorkerLocation::Local,
                },
                "go".to_owned(),
            )
            .await
            .expect("session")
    }

    pub fn runs(&self) -> Vec<HookRun> {
        let hooks = self.store.reader().expect("reader").hooks(100);
        hooks
            .expect("hooks")
            .into_iter()
            .flat_map(|hook| hook.runs)
            .collect()
    }

    pub async fn run_that(&self, found: impl Fn(&HookRun) -> bool) -> HookRun {
        let mut changes = self.store.subscribe_changes();
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(run) = self.runs().into_iter().find(&found) {
                    return run;
                }
                changes.changed().await.expect("the store is open");
            }
        })
        .await
        .expect("the run in time")
    }
}

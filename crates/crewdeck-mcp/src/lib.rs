mod assistant;
mod shell_folders;
mod tickets;
mod tools;
mod validate;

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{Request, Response, StatusCode, header};
use axum::middleware::Next;
use axum::response::IntoResponse;
use crewdeck_store::Store;
use crewdeck_types::{AgentSessionId, SessionRole, TaskId};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub use assistant::{
    AssistantBackend, AssistantCall, AssistantToolError, DirectionScope, SettleOutcome,
};
pub use shell_folders::ShellFolders;
pub use tickets::{TICKET_MAX, TicketCall, TicketReader, TicketReading};
pub use validate::{
    BODY_MAX_BYTES, CardError, OPTION_ID_MAX_CHARS, OPTION_LABEL_MAX_CHARS, OPTIONS_MAX,
    OPTIONS_MIN, REASON_MAX_CHARS, TITLE_MAX_CHARS,
};

pub fn crew_tool_names() -> Vec<String> {
    tools::crew_tool_names()
}

pub const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;

const SHELL_REPORT_PATH: &str = "/hooks/shell";
const SESSION_KEY_BYTES: usize = 32;
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Store(#[from] crewdeck_store::Error),
    #[error("task {0} not found")]
    UnknownTask(TaskId),
    #[error("randomness failed: {0}")]
    Random(String),
    #[error("a blocking task failed to join: {0}")]
    Join(String),
    #[error("the MCP server stopped with an error: {0}")]
    Serve(#[source] std::io::Error),
    #[error("the MCP server task failed: {0}")]
    ServeTask(#[source] tokio::task::JoinError),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct GrantId(Uuid);

impl GrantId {
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for GrantId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for GrantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "GrantId({})", self.0)
    }
}

impl fmt::Display for GrantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub struct SessionKey(String);

impl SessionKey {
    fn mint() -> Result<Self> {
        let mut bytes = [0u8; SESSION_KEY_BYTES];
        getrandom::fill(&mut bytes).map_err(|err| Error::Random(err.to_string()))?;
        let mut hex = String::with_capacity(SESSION_KEY_BYTES * 2);
        for byte in bytes {
            hex.push(char::from(HEX_DIGITS[usize::from(byte >> 4)]));
            hex.push(char::from(HEX_DIGITS[usize::from(byte & 0x0f)]));
        }
        Ok(Self(hex))
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.0.as_bytes()).into()
    }
}

impl fmt::Debug for SessionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionKey(<redacted>)")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Caller {
    pub(crate) grant: GrantId,
    pub(crate) task_id: TaskId,
    pub(crate) session_id: Option<AgentSessionId>,
    pub(crate) role: SessionRole,
    pub(crate) shell_folders: Arc<ShellFolders>,
}

pub struct AssistantGrant {
    pub id: GrantId,
    pub url: String,
    key: SessionKey,
}

impl AssistantGrant {
    #[must_use]
    pub fn headers(&self) -> Vec<(String, String)> {
        vec![(
            "Authorization".to_owned(),
            format!("Bearer {}", self.key.expose()),
        )]
    }

    #[must_use]
    pub fn key(&self) -> &SessionKey {
        &self.key
    }
}

impl fmt::Debug for AssistantGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssistantGrant")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("key", &self.key)
            .finish()
    }
}

pub struct SessionGrant {
    pub id: GrantId,
    pub task_id: TaskId,
    pub session_id: Option<AgentSessionId>,
    pub url: String,
    pub shell_report_url: String,
    pub shell_folders: Arc<ShellFolders>,
    key: SessionKey,
}

impl SessionGrant {
    #[must_use]
    pub fn headers(&self) -> Vec<(String, String)> {
        vec![(
            "Authorization".to_owned(),
            format!("Bearer {}", self.key.expose()),
        )]
    }

    #[must_use]
    pub fn key(&self) -> &SessionKey {
        &self.key
    }
}

impl fmt::Debug for SessionGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionGrant")
            .field("id", &self.id)
            .field("task_id", &self.task_id)
            .field("session_id", &self.session_id)
            .field("url", &self.url)
            .field("key", &self.key)
            .finish()
    }
}

#[derive(Clone)]
enum GrantCaller {
    Task(Caller),
    Assistant {
        grant: GrantId,
        backend: Arc<dyn AssistantBackend>,
    },
}

impl GrantCaller {
    fn grant(&self) -> GrantId {
        match self {
            Self::Task(caller) => caller.grant,
            Self::Assistant { grant, .. } => *grant,
        }
    }
}

#[derive(Default)]
struct Registry {
    grants: RwLock<HashMap<[u8; 32], GrantCaller>>,
}

impl Registry {
    fn insert(&self, key: &SessionKey, caller: GrantCaller) {
        self.grants
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.hash(), caller);
    }

    fn lookup(&self, token: &str) -> Option<GrantCaller> {
        let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.grants
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&hash)
            .cloned()
    }

    fn remove(&self, grant: GrantId) {
        self.grants
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, caller| caller.grant() != grant);
    }
}

pub struct McpServer {
    addr: SocketAddr,
    registry: Arc<Registry>,
    store: Arc<Store>,
    tickets: tickets::TicketSlot,
    cancel: CancellationToken,
    serving: Mutex<Option<JoinHandle<std::io::Result<()>>>>,
}

impl McpServer {
    pub async fn start(store: Arc<Store>) -> Result<McpServer> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let registry = Arc::new(Registry::default());
        let cancel = CancellationToken::new();

        let tool_store = Arc::clone(&store);
        let tickets = tickets::TicketSlot::default();
        let tool_tickets = tickets.clone();
        let service: StreamableHttpService<tools::CrewdeckTools, LocalSessionManager> =
            StreamableHttpService::new(
                move || {
                    Ok(tools::CrewdeckTools::new(
                        Arc::clone(&tool_store),
                        tool_tickets.clone(),
                    ))
                },
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default()
                    .with_legacy_session_mode(false)
                    .with_json_response(true)
                    .with_sse_keep_alive(None)
                    .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES)
                    .with_cancellation_token(cancel.child_token()),
            );

        let assistant_service: StreamableHttpService<
            assistant::AssistantTools,
            LocalSessionManager,
        > = StreamableHttpService::new(
            move || Ok(assistant::AssistantTools::new()),
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default()
                .with_legacy_session_mode(false)
                .with_json_response(true)
                .with_sse_keep_alive(None)
                .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES)
                .with_cancellation_token(cancel.child_token()),
        );
        let router = axum::Router::new()
            .route_service("/mcp", service)
            .route_service("/mcp/assistant", assistant_service)
            .route(
                SHELL_REPORT_PATH,
                axum::routing::post(shell_folders::receive)
                    .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES)),
            )
            .layer(axum::middleware::from_fn_with_state(
                Arc::clone(&registry),
                authorize,
            ));

        let shutdown = cancel.clone();
        let serving = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await
        });

        Ok(McpServer {
            addr,
            registry,
            store,
            tickets,
            cancel,
            serving: Mutex::new(Some(serving)),
        })
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    #[must_use]
    pub fn assistant_url(&self) -> String {
        format!("http://{}/mcp/assistant", self.addr)
    }

    pub fn serve_tickets(&self, reader: Arc<dyn TicketReader>) {
        self.tickets.set(reader);
    }

    pub fn register_assistant(&self, backend: Arc<dyn AssistantBackend>) -> Result<AssistantGrant> {
        let key = SessionKey::mint()?;
        let grant = GrantId::new();
        self.registry
            .insert(&key, GrantCaller::Assistant { grant, backend });
        Ok(AssistantGrant {
            id: grant,
            url: self.assistant_url(),
            key,
        })
    }

    pub async fn register(&self, task_id: TaskId) -> Result<SessionGrant> {
        self.register_bound(task_id, None, SessionRole::Builder)
            .await
    }

    pub async fn register_session(
        &self,
        task_id: TaskId,
        session_id: AgentSessionId,
        role: SessionRole,
    ) -> Result<SessionGrant> {
        self.register_bound(task_id, Some(session_id), role).await
    }

    async fn register_bound(
        &self,
        task_id: TaskId,
        session_id: Option<AgentSessionId>,
        role: SessionRole,
    ) -> Result<SessionGrant> {
        let store = Arc::clone(&self.store);
        let exists = tokio::task::spawn_blocking(move || store.reader()?.task(task_id))
            .await
            .map_err(|err| Error::Join(err.to_string()))?
            .map_err(Error::Store)?;
        if exists.is_none() {
            return Err(Error::UnknownTask(task_id));
        }
        let key = SessionKey::mint()?;
        let grant = GrantId::new();
        let shell_folders = Arc::new(ShellFolders::default());
        self.registry.insert(
            &key,
            GrantCaller::Task(Caller {
                grant,
                task_id,
                session_id,
                role,
                shell_folders: Arc::clone(&shell_folders),
            }),
        );
        Ok(SessionGrant {
            id: grant,
            task_id,
            session_id,
            url: self.url(),
            shell_report_url: format!("http://{}{SHELL_REPORT_PATH}", self.addr),
            shell_folders,
            key,
        })
    }

    pub fn revoke(&self, grant: GrantId) {
        self.registry.remove(grant);
    }

    pub async fn shutdown(&self) -> Result<()> {
        self.cancel.cancel();
        let serving = self
            .serving
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(serving) = serving else {
            return Ok(());
        };
        serving
            .await
            .map_err(Error::ServeTask)?
            .map_err(Error::Serve)
    }
}

async fn authorize(
    State(registry): State<Arc<Registry>>,
    mut request: Request<Body>,
    next: Next,
) -> Response<Body> {
    let mut values = request.headers().get_all(header::AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        return refuse();
    };
    if values.next().is_some() {
        return refuse();
    }
    let Ok(value) = value.to_str() else {
        return refuse();
    };
    let Some((scheme, token)) = value.split_once(' ') else {
        return refuse();
    };
    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() || token.contains(' ') {
        return refuse();
    }
    let Some(caller) = registry.lookup(token) else {
        return refuse();
    };
    match (request.uri().path(), caller) {
        ("/mcp", GrantCaller::Task(caller)) => {
            request.extensions_mut().insert(caller);
        }
        (SHELL_REPORT_PATH, GrantCaller::Task(caller)) if caller.role == SessionRole::Builder => {
            request.extensions_mut().insert(caller);
        }
        ("/mcp/assistant", GrantCaller::Assistant { backend, .. }) => {
            request
                .extensions_mut()
                .insert(assistant::AssistantCaller { backend });
        }
        _ => return refuse(),
    }
    next.run(request).await
}

fn refuse() -> Response<Body> {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        "unauthorized",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::Arc;

    use crewdeck_store::Store;

    use super::{Error, McpServer};

    async fn started() -> (McpServer, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
        (McpServer::start(store).await.unwrap(), dir)
    }

    fn replace_serving(server: &mut McpServer, serving: tokio::task::JoinHandle<io::Result<()>>) {
        let replaced = server.serving.get_mut().unwrap().replace(serving);
        replaced.unwrap().abort();
    }

    #[tokio::test]
    async fn shutdown_of_a_healthy_server_succeeds() {
        let (server, _dir) = started().await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_reports_a_serve_error() {
        let (mut server, _dir) = started().await;
        replace_serving(
            &mut server,
            tokio::spawn(async { Err(io::Error::other("listener failed")) }),
        );
        let err = server.shutdown().await.unwrap_err();
        assert!(matches!(&err, Error::Serve(source) if source.to_string() == "listener failed"));
        assert_eq!(
            err.to_string(),
            "the MCP server stopped with an error: listener failed"
        );
    }

    #[tokio::test]
    async fn shutdown_reports_a_crashed_serve_task() {
        let (mut server, _dir) = started().await;
        replace_serving(
            &mut server,
            tokio::spawn(async { panic!("serve task crashed") }),
        );
        let err = server.shutdown().await.unwrap_err();
        assert!(matches!(&err, Error::ServeTask(source) if source.is_panic()));
    }
}

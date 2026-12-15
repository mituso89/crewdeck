mod tools;
mod validate;

use std::collections::HashMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response, StatusCode, header};
use axum::middleware::Next;
use axum::response::IntoResponse;
use crewdeck_store::Store;
use crewdeck_types::TaskId;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub use validate::{
    BODY_MAX_BYTES, CardError, OPTION_ID_MAX_CHARS, OPTION_LABEL_MAX_CHARS, OPTIONS_MAX,
    OPTIONS_MIN, REASON_MAX_CHARS, TITLE_MAX_CHARS,
};

pub const MAX_REQUEST_BODY_BYTES: usize = 256 * 1024;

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
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|err| Error::Random(err.to_string()))?;
        let mut hex = String::with_capacity(64);
        for byte in bytes {
            use fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct Caller {
    pub(crate) grant: GrantId,
    pub(crate) task_id: TaskId,
}

pub struct SessionGrant {
    pub id: GrantId,
    pub task_id: TaskId,
    pub url: String,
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
            .field("url", &self.url)
            .field("key", &self.key)
            .finish()
    }
}

#[derive(Default)]
struct Registry {
    grants: RwLock<HashMap<[u8; 32], Caller>>,
}

impl Registry {
    fn insert(&self, key: &SessionKey, caller: Caller) {
        self.grants
            .write()
            .expect("grant registry poisoned")
            .insert(key.hash(), caller);
    }

    fn lookup(&self, token: &str) -> Option<Caller> {
        let hash: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        self.grants
            .read()
            .expect("grant registry poisoned")
            .get(&hash)
            .copied()
    }

    fn remove(&self, grant: GrantId) {
        self.grants
            .write()
            .expect("grant registry poisoned")
            .retain(|_, caller| caller.grant != grant);
    }
}

pub struct McpServer {
    addr: SocketAddr,
    registry: Arc<Registry>,
    store: Arc<Store>,
    cancel: CancellationToken,
    serving: JoinHandle<()>,
}

impl McpServer {
    pub async fn start(store: Arc<Store>) -> Result<McpServer> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let registry = Arc::new(Registry::default());
        let cancel = CancellationToken::new();

        let tool_store = store.clone();
        let service: StreamableHttpService<tools::CrewdeckTools, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(tools::CrewdeckTools::new(tool_store.clone())),
                Arc::new(LocalSessionManager::default()),
                StreamableHttpServerConfig::default()
                    .with_legacy_session_mode(false)
                    .with_json_response(true)
                    .with_sse_keep_alive(None)
                    .with_max_request_body_bytes(MAX_REQUEST_BODY_BYTES)
                    .with_cancellation_token(cancel.child_token()),
            );

        let router = axum::Router::new().route_service("/mcp", service).layer(
            axum::middleware::from_fn_with_state(registry.clone(), authorize),
        );

        let shutdown = cancel.clone();
        let serving = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await;
        });

        Ok(McpServer {
            addr,
            registry,
            store,
            cancel,
            serving,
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

    pub async fn register(&self, task_id: TaskId) -> Result<SessionGrant> {
        let store = self.store.clone();
        let exists = tokio::task::spawn_blocking(move || store.reader()?.task(task_id))
            .await
            .map_err(|err| Error::Join(err.to_string()))?
            .map_err(Error::Store)?;
        if exists.is_none() {
            return Err(Error::UnknownTask(task_id));
        }
        let key = SessionKey::mint()?;
        let grant = GrantId::new();
        self.registry.insert(&key, Caller { grant, task_id });
        Ok(SessionGrant {
            id: grant,
            task_id,
            url: self.url(),
            key,
        })
    }

    pub fn revoke(&self, grant: GrantId) {
        self.registry.remove(grant);
    }

    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.serving.await;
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
    request.extensions_mut().insert(caller);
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

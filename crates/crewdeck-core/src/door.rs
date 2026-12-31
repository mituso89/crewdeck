mod caller;
mod control;

use std::io::Result;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::IncomingStream;
use axum::{Json, Router};
pub use control::{CONTROL_FILE, Control, remove_old_control_files};
use control::{ControlFile, new_token};
use crewdeck_store::Reader;
use crewdeck_types::{CommandError, CoreReply, CoreRequest, DeviceId, MESSAGE_MAX_BYTES};
use tokio::net::TcpListener;
use tokio::sync::{OnceCell, oneshot, watch};
use tokio::task::JoinHandle;
use tower_http::compression::CompressionLayer;

use crate::{Core, command_error, read};

pub const DOOR_REQUEST_PATH: &str = "/request";
pub const DOOR_PING_PATH: &str = "/ping";
const REQUEST_MAX_BYTES: usize = 2 * MESSAGE_MAX_BYTES;
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const COMPUTERS_NOT_LET_IN: &str = "this computer does not let other computers in; on that computer, turn on Let my other computers in under Settings > Computers, or run crewdeck-cli let-computers-in on";
const FROM_AN_AGENT: &str = "a program that the assistant or a crewmate started cannot control crewdeck; the user can do this in the app or in their own terminal";

pub fn require_computers_let_in(reader: &Reader) -> std::result::Result<(), CommandError> {
    let settings = reader.settings().map_err(|error| command_error(&error))?;
    if settings.let_computers_in {
        Ok(())
    } else {
        Err(CommandError {
            message: COMPUTERS_NOT_LET_IN.to_owned(),
        })
    }
}

#[derive(Clone)]
struct DoorState {
    core: Arc<Core>,
    device_id: DeviceId,
    token: Arc<str>,
}

#[derive(Clone)]
struct Caller {
    address: SocketAddr,
    is_from_an_agent: Arc<OnceCell<bool>>,
}

impl Connected<IncomingStream<'_, TcpListener>> for Caller {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self {
            address: *stream.remote_addr(),
            is_from_an_agent: Arc::default(),
        }
    }
}

impl Caller {
    async fn is_from_an_agent(&self) -> bool {
        let address = self.address;
        *self
            .is_from_an_agent
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(move || caller::is_from_an_agent(address))
                    .await
                    .unwrap_or(false)
            })
            .await
    }
}

struct Refusal(StatusCode, CommandError);

impl Refusal {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self(
            status,
            CommandError {
                message: message.into(),
            },
        )
    }
}

impl From<CommandError> for Refusal {
    fn from(error: CommandError) -> Self {
        Self(StatusCode::BAD_REQUEST, error)
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

pub struct Door {
    file: ControlFile,
    stop: oneshot::Sender<()>,
    serving: JoinHandle<()>,
}

impl Door {
    pub async fn open(core: Arc<Core>, device_id: DeviceId) -> Result<Self> {
        remove_old_control_files(&core.data_dir)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let control = Control {
            url: format!("http://{}", listener.local_addr()?),
            token: new_token()?,
            device_id,
        };
        let data_dir = core.data_dir.clone();
        let state = DoorState {
            core,
            device_id,
            token: Arc::from(control.token.as_str()),
        };
        let routes = Router::new()
            .route(DOOR_PING_PATH, get(ping))
            .route(DOOR_REQUEST_PATH, post(request))
            .layer(DefaultBodyLimit::max(REQUEST_MAX_BYTES))
            .layer(from_fn_with_state(state.clone(), authorize))
            .layer(CompressionLayer::new())
            .with_state(state)
            .into_make_service_with_connect_info::<Caller>();
        let (stop, stopped) = oneshot::channel::<()>();
        let serving = tokio::spawn(async move {
            let result = axum::serve(listener, routes)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
            if let Err(error) = result {
                eprintln!("crewdeck: the control server stopped with an error: {error}");
            }
        });
        Ok(Self {
            file: ControlFile::write(&data_dir, &control)?,
            stop,
            serving,
        })
    }

    pub async fn close(self) {
        let Self {
            file,
            stop,
            mut serving,
        } = self;
        drop(file);
        let _ = stop.send(());
        if tokio::time::timeout(CLOSE_WAIT, &mut serving)
            .await
            .is_err()
        {
            serving.abort();
        }
    }
}

async fn authorize(
    State(state): State<DoorState>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if token.is_some_and(|token| constant_time_eq(token.as_bytes(), state.token.as_bytes())) {
        next.run(request).await
    } else {
        Refusal::new(StatusCode::UNAUTHORIZED, "unauthorized").into_response()
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0_u8, |different, (left, right)| different | (left ^ right))
            == 0
}

async fn ping() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn request(
    State(state): State<DoorState>,
    ConnectInfo(caller): ConnectInfo<Caller>,
    request: std::result::Result<Json<CoreRequest>, JsonRejection>,
) -> std::result::Result<Json<CoreReply>, Refusal> {
    let Json(request) = request.map_err(|error| Refusal::new(error.status(), error.body_text()))?;
    if caller.is_from_an_agent().await {
        return Err(Refusal::new(StatusCode::FORBIDDEN, FROM_AN_AGENT));
    }
    if request.device_id != state.device_id {
        read(&state.core.store, |reader| {
            Ok(require_computers_let_in(reader))
        })
        .await?
        .map_err(|error| Refusal(StatusCode::FORBIDDEN, error))?;
    }
    Ok(Json(state.core.carry_out(request).await?))
}

pub struct DoorKeeper {
    quit: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl DoorKeeper {
    #[must_use]
    pub fn start(core: Arc<Core>, device_id: DeviceId) -> Self {
        let (quit, quitting) = watch::channel(false);
        Self {
            quit,
            task: tokio::spawn(keep_door(core, device_id, quitting)),
        }
    }

    pub async fn stop(self) {
        self.quit.send_replace(true);
        if let Err(error) = self.task.await {
            eprintln!("crewdeck: the door for other computers stopped with an error: {error}");
        }
    }
}

async fn keep_door(core: Arc<Core>, device_id: DeviceId, mut quitting: watch::Receiver<bool>) {
    if let Err(error) = remove_old_control_files(&core.data_dir) {
        eprintln!("crewdeck: an old control file could not be removed: {error}");
    }
    let mut changes = core.store.subscribe_changes();
    let mut door = None;
    let mut let_in = false;
    loop {
        match read(&core.store, Reader::settings).await {
            Ok(settings) if settings.let_computers_in != let_in => {
                let_in = settings.let_computers_in;
                if let Some(open) = door.take() {
                    Door::close(open).await;
                }
                if let_in {
                    door = Door::open(Arc::clone(&core), device_id)
                        .await
                        .inspect_err(|error| {
                            eprintln!("crewdeck: other computers cannot be let in: {error}");
                        })
                        .ok();
                }
            }
            Ok(_) => {}
            Err(error) => eprintln!(
                "crewdeck: the setting for other computers could not be read: {}",
                error.message
            ),
        }
        tokio::select! {
            biased;
            _ = quitting.wait_for(|quit| *quit) => break,
            changed = changes.changed() => if changed.is_err() || core.store.is_closed() {
                break;
            },
        }
    }
    if let Some(open) = door {
        open.close().await;
    }
}

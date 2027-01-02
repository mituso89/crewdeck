mod caller;
#[cfg(target_os = "linux")]
mod connection;
mod control;

use std::io::Result;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::serve::IncomingStream;
use axum::{Json, Router};
pub use control::{CONTROL_FILE, Control, remove_old_control_files};
use control::{ControlFile, new_token};
use crewdeck_store::Reader;
use crewdeck_types::{CommandError, CoreReply, CoreRequest, DeviceId, MESSAGE_MAX_BYTES};
use tokio::net::TcpListener;
use tokio::sync::{OnceCell, watch};
use tokio::task::JoinHandle;
use tower_http::compression::CompressionLayer;

use crate::computers::answer_link;
use crate::{Core, LinkAsk, LinkResult, LinkVersion, command_error, read};

pub const DOOR_REQUEST_PATH: &str = "/request";
pub const DOOR_PING_PATH: &str = "/ping";
pub const DOOR_LINK_PATH: &str = "/link";
const REQUEST_MAX_BYTES: usize = 2 * MESSAGE_MAX_BYTES;
const CLOSE_WAIT: Duration = Duration::from_secs(5);
pub(crate) const HOW_TO_LET_COMPUTERS_IN: &str = "on that computer, turn on Let my other computers in under Settings > Computers, or run crewdeck-cli let-computers-in on";
const FROM_AN_AGENT: &str = "a program that the assistant or a crewmate started cannot control crewdeck; the user can do this in the app or in their own terminal";

pub fn require_computers_let_in(reader: &Reader) -> std::result::Result<(), CommandError> {
    let settings = reader.settings().map_err(|error| command_error(&error))?;
    if settings.let_computers_in {
        Ok(())
    } else {
        Err(CommandError {
            message: format!(
                "this computer does not let other computers in; {HOW_TO_LET_COMPUTERS_IN}"
            ),
        })
    }
}

pub(crate) async fn computers_are_let_in(core: &Core) -> std::result::Result<(), CommandError> {
    read(&core.store, |reader| Ok(require_computers_let_in(reader))).await?
}

#[derive(Clone)]
struct DoorState {
    core: Arc<Core>,
    device_id: DeviceId,
    token: Arc<str>,
    closing: watch::Receiver<bool>,
}

#[derive(Clone)]
struct Caller {
    address: SocketAddr,
    door: Option<SocketAddr>,
    is_from_an_agent: Arc<OnceCell<bool>>,
}

impl Connected<IncomingStream<'_, TcpListener>> for Caller {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        Self {
            address: *stream.remote_addr(),
            door: stream.io().local_addr().ok(),
            is_from_an_agent: Arc::default(),
        }
    }
}

impl Caller {
    async fn is_from_an_agent(&self) -> bool {
        let (address, door) = (self.address, self.door);
        *self
            .is_from_an_agent
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(move || caller::is_from_an_agent(address, door))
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
    closing: watch::Sender<bool>,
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
            running: LinkVersion::of_this_crewdeck(),
        };
        let data_dir = core.data_dir.clone();
        let (closing, mut closed) = watch::channel(false);
        let state = DoorState {
            core,
            device_id,
            token: Arc::from(control.token.as_str()),
            closing: closed.clone(),
        };
        let routes = Router::new()
            .route(DOOR_REQUEST_PATH, post(request))
            .route(DOOR_LINK_PATH, post(link))
            .layer(from_fn(refuse_agents))
            .route(DOOR_PING_PATH, get(ping))
            .layer(DefaultBodyLimit::max(REQUEST_MAX_BYTES))
            .layer(from_fn_with_state(state.clone(), authorize))
            .layer(CompressionLayer::new())
            .with_state(state)
            .into_make_service_with_connect_info::<Caller>();
        let serving = tokio::spawn(async move {
            let result = axum::serve(listener, routes)
                .with_graceful_shutdown(async move {
                    let _ = closed.wait_for(|closing| *closing).await;
                })
                .await;
            if let Err(error) = result {
                eprintln!("crewdeck: the control server stopped with an error: {error}");
            }
        });
        Ok(Self {
            file: ControlFile::write(&data_dir, &control)?,
            closing,
            serving,
        })
    }

    pub async fn close(self) {
        let Self {
            file,
            closing,
            mut serving,
        } = self;
        drop(file);
        closing.send_replace(true);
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

async fn refuse_agents(
    ConnectInfo(caller): ConnectInfo<Caller>,
    request: Request,
    next: Next,
) -> Response {
    if caller.is_from_an_agent().await {
        Refusal::new(StatusCode::FORBIDDEN, FROM_AN_AGENT).into_response()
    } else {
        next.run(request).await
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
    request: std::result::Result<Json<CoreRequest>, JsonRejection>,
) -> std::result::Result<Json<CoreReply>, Refusal> {
    let Json(request) = request.map_err(|error| Refusal::new(error.status(), error.body_text()))?;
    if request.device_id != state.device_id {
        let allowed = state.core.remote_access.require().await;
        allowed.map_err(|error| Refusal(StatusCode::FORBIDDEN, error))?;
        computers_are_let_in(&state.core)
            .await
            .map_err(|error| Refusal(StatusCode::FORBIDDEN, error))?;
    }
    Ok(Json(state.core.carry_out(request).await?))
}

async fn link(State(state): State<DoorState>, Json(ask): Json<LinkAsk>) -> Json<LinkResult> {
    Json(answer_link(ask, &state.core, state.closing).await)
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
    let mut asked_for = false;
    let mut was_wanted = false;
    loop {
        match read(&core.store, Reader::settings).await {
            Ok(settings) => asked_for = settings.let_computers_in,
            Err(error) => eprintln!(
                "crewdeck: the setting for other computers could not be read: {}",
                error.message
            ),
        }
        let is_wanted = asked_for
            && tokio::select! {
                biased;
                _ = quitting.wait_for(|quit| *quit) => break,
                allowed = core.remote_access.require() => allowed.is_ok(),
            };
        if is_wanted != was_wanted {
            was_wanted = is_wanted;
            if let Some(open) = door.take() {
                Door::close(open).await;
            }
            if is_wanted {
                door = Door::open(Arc::clone(&core), device_id)
                    .await
                    .inspect_err(|error| {
                        eprintln!("crewdeck: other computers cannot be let in: {error}");
                    })
                    .ok();
            }
        }
        let policy_changed = async {
            if is_wanted {
                core.remote_access.until_turned_off().await;
            } else {
                core.remote_access.until_allowed().await;
            }
        };
        tokio::select! {
            biased;
            _ = quitting.wait_for(|quit| *quit) => break,
            changed = changes.changed() => if changed.is_err() || core.store.is_closed() {
                break;
            },
            () = policy_changed, if asked_for => {}
        }
    }
    if let Some(open) = door {
        open.close().await;
    }
}

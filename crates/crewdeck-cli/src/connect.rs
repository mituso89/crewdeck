use std::io::Write as _;
use std::path::Path;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use crewdeck_core::{
    LINK_LINE_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello, LinkRefusal, LinkRequest, LinkResult,
    answer_link, lets_computers_in,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::{
    ApiError, CONTROL_ANSWER_WAIT, ControlState, NoCore, ask_core, control_auth, running_core,
};

pub(crate) async fn link_handler(
    State(state): State<ControlState>,
    headers: HeaderMap,
    Json(ask): Json<LinkAsk>,
) -> Result<Json<LinkResult>, ApiError> {
    control_auth(&headers, &state.token)?;
    let answer = answer_link(ask, lets_computers_in(), &state.profiles, &state.data_dir).await;
    Ok(Json(answer))
}

pub(crate) async fn connect(data_dir: &Path) -> Result<(), String> {
    send(&LinkHello::of_this_crewdeck())?;
    let mut requests = BufReader::new(tokio::io::stdin());
    while let Some(line) = next_line(&mut requests).await? {
        let request: LinkRequest = serde_json::from_slice(&line)
            .map_err(|error| format!("the other computer sent an unknown request: {error}"))?;
        send(&LinkAnswer {
            id: request.id,
            result: result(data_dir, request.ask).await,
        })?;
    }
    Ok(())
}

async fn next_line(requests: &mut BufReader<tokio::io::Stdin>) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    let most = u64::try_from(LINK_LINE_MAX_BYTES).unwrap_or(u64::MAX);
    requests
        .take(most)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|error| error.to_string())?;
    Ok((line.last() == Some(&b'\n')).then_some(line))
}

async fn result(data_dir: &Path, ask: LinkAsk) -> LinkResult {
    let refused = |reason, message| LinkResult::Refused { reason, message };
    let control = match running_core(data_dir).await {
        Ok(control) => control,
        Err(NoCore::NotRunning(message)) => return refused(LinkRefusal::NotRunning, message),
        Err(NoCore::WithoutControl(message)) => {
            return refused(LinkRefusal::CannotAnswerOthers, message);
        }
        Err(NoCore::Failed(message)) => return refused(LinkRefusal::Failed, message),
    };
    ask_core(&control, "/link", &ask, CONTROL_ANSWER_WAIT)
        .await
        .unwrap_or_else(|message| refused(LinkRefusal::Failed, message))
}

fn send(message: &impl Serialize) -> Result<(), String> {
    let mut line = serde_json::to_vec(message).map_err(|error| error.to_string())?;
    line.push(b'\n');
    let mut output = std::io::stdout();
    output
        .write_all(&line)
        .and_then(|()| output.flush())
        .map_err(|error| error.to_string())
}

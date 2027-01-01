use std::io::Write as _;
use std::path::Path;

use crewdeck_core::{
    DOOR_LINK_PATH, LINK_LINE_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello, LinkRefusal, LinkRequest,
    LinkResult,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use crate::{CONTROL_ANSWER_WAIT, NoCore, post_to_door, running_core};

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
    post_to_door(&control, DOOR_LINK_PATH, &ask, CONTROL_ANSWER_WAIT)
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

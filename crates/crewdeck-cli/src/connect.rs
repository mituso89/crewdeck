use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_core::{
    DOOR_LINK_PATH, LINK_ANSWER_MAX_BYTES, LINK_REQUEST_MAX_BYTES, LinkAnswer, LinkAsk, LinkHello,
    LinkRefusal, LinkRequest, LinkResult, LinkVersion,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Stdin, Stdout};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;

use crate::installed::cli_install;
use crate::{CONTROL_ANSWER_WAIT, NoCore, post_to_door, running_core};

const REQUEST_WAIT: Duration = Duration::from_mins(40);
const LAST_ANSWERS_WAIT: Duration = Duration::from_secs(1);

pub(crate) async fn connect(data_dir: &Path) -> Result<(), String> {
    let output = Arc::new(Mutex::new(tokio::io::stdout()));
    send(&output, line_of(&hello(data_dir).await)?).await?;
    let (lines, mut requests) = mpsc::channel(1);
    tokio::spawn(read_lines(BufReader::new(tokio::io::stdin()), lines));
    let mut answering = JoinSet::new();
    loop {
        tokio::select! {
            Some(answered) = answering.join_next() => {
                answered.map_err(|error| error.to_string())??;
            }
            line = requests.recv() => {
                let Some(line) = line else { break };
                let LinkRequest { id, ask } = serde_json::from_slice(&line?).map_err(|error| {
                    format!("the other computer sent an unknown request: {error}")
                })?;
                let output = Arc::clone(&output);
                let data_dir = data_dir.to_path_buf();
                answering.spawn(async move {
                    let result = result(&data_dir, ask).await?;
                    send(&output, answer_line(id, result)?).await
                });
            }
        }
    }
    let rest = async { while answering.join_next().await.is_some() {} };
    let _ = tokio::time::timeout(LAST_ANSWERS_WAIT, rest).await;
    Ok(())
}

async fn hello(data_dir: &Path) -> LinkHello {
    let running = running_core(data_dir).await.ok();
    LinkHello {
        cli: LinkVersion::of_this_crewdeck(),
        running: running.map(|control| control.running),
    }
}

async fn read_lines(mut requests: BufReader<Stdin>, lines: mpsc::Sender<Result<Vec<u8>, String>>) {
    while let Some(line) = next_line(&mut requests).await.transpose() {
        let failed = line.is_err();
        if lines.send(line).await.is_err() || failed {
            return;
        }
    }
}

async fn next_line(requests: &mut BufReader<Stdin>) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    let most = u64::try_from(LINK_REQUEST_MAX_BYTES).unwrap_or(u64::MAX);
    requests
        .take(most)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|error| error.to_string())?;
    Ok((line.last() == Some(&b'\n')).then_some(line))
}

async fn result(data_dir: &Path, ask: LinkAsk) -> Result<LinkResult, String> {
    let refused = |reason, message| Ok(LinkResult::Refused { reason, message });
    let control = match running_core(data_dir).await {
        Ok(control) => control,
        Err(NoCore::NotRunning(message)) => return refused(LinkRefusal::NotRunning, message),
        Err(NoCore::WithoutControl(message)) => {
            return refused(LinkRefusal::CannotAnswerOthers, message);
        }
        Err(NoCore::OffByPolicy(message)) => return refused(LinkRefusal::OffByPolicy, message),
        Err(NoCore::Failed(message)) => return refused(LinkRefusal::Failed, message),
    };
    if !matches!(ask, LinkAsk::Update { .. }) && !control.running.fits_this_crewdeck() {
        return Err(
            "the crewdeck that runs here and this crewdeck-cli have different connection versions"
                .to_owned(),
        );
    }
    let wait = match ask {
        LinkAsk::Request { .. } | LinkAsk::Copy { .. } => REQUEST_WAIT,
        LinkAsk::About | LinkAsk::Changed { .. } | LinkAsk::Update { .. } => CONTROL_ANSWER_WAIT,
    };
    match post_to_door(&control, DOOR_LINK_PATH, &ask, wait).await {
        Ok(LinkResult::Update { app, .. }) => Ok(LinkResult::Update {
            app,
            cli: Some(cli_install(data_dir).await),
        }),
        Ok(result) => Ok(result),
        Err(message) => refused(LinkRefusal::Failed, message),
    }
}

fn answer_line(id: u64, result: LinkResult) -> Result<Vec<u8>, String> {
    let line = line_of(&LinkAnswer { id, result })?;
    if line.len() <= LINK_ANSWER_MAX_BYTES {
        return Ok(line);
    }
    let result = LinkResult::Refused {
        reason: LinkRefusal::Failed,
        message: "the answer is too large to send to another computer".to_owned(),
    };
    line_of(&LinkAnswer { id, result })
}

fn line_of(message: &impl Serialize) -> Result<Vec<u8>, String> {
    let mut line = serde_json::to_vec(message).map_err(|error| error.to_string())?;
    line.push(b'\n');
    Ok(line)
}

async fn send(output: &Mutex<Stdout>, line: Vec<u8>) -> Result<(), String> {
    let mut output = output.lock().await;
    output
        .write_all(&line)
        .await
        .map_err(|error| error.to_string())?;
    output.flush().await.map_err(|error| error.to_string())
}

use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, Command};

use crate::kept::{read_both, read_into};
use crate::{KeptOutput, ProcessTree};

const LAST_OUTPUT_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub time: Duration,
    pub output_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Exited(ExitStatus),
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub ended: Ended,
    pub stdout: KeptOutput,
    pub stderr: KeptOutput,
}

impl Finished {
    #[must_use]
    pub fn succeeded(&self) -> bool {
        matches!(self.ended, Ended::Exited(status) if status.success())
    }
}

pub async fn run(
    mut command: Command,
    input: Option<Vec<u8>>,
    limits: Limits,
) -> io::Result<Finished> {
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut tree = spawn(command)?;
    let pipes = (tree.stdin(), tree.stdout(), tree.stderr());
    let mut stdout = KeptOutput::default();
    let mut stderr = KeptOutput::default();
    let ended = watch(&mut tree, limits.time, async {
        tokio::join!(
            write_all(pipes.0, input),
            read_into(&mut stdout, pipes.1, limits.output_bytes),
            read_into(&mut stderr, pipes.2, limits.output_bytes),
        );
    })
    .await?;
    Ok(Finished {
        ended,
        stdout,
        stderr,
    })
}

pub async fn run_in_one_output(
    mut command: Command,
    limits: Limits,
) -> io::Result<(Ended, KeptOutput)> {
    command.stdin(Stdio::null());
    let mut tree = spawn(command)?;
    let pipes = (tree.stdout(), tree.stderr());
    let mut output = KeptOutput::default();
    let ended = watch(
        &mut tree,
        limits.time,
        read_both(&mut output, pipes.0, pipes.1, limits.output_bytes),
    )
    .await?;
    Ok((ended, output))
}

fn spawn(mut command: Command) -> io::Result<ProcessTree> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    ProcessTree::spawn(command)
}

async fn watch(
    tree: &mut ProcessTree,
    time: Duration,
    streams: impl Future<Output = ()>,
) -> io::Result<Ended> {
    tokio::pin!(streams);
    let mut streaming = true;
    let ended = {
        let exited = tokio::time::timeout(time, tree.exited());
        tokio::pin!(exited);
        loop {
            tokio::select! {
                ended = &mut exited => break ended,
                () = &mut streams, if streaming => streaming = false,
            }
        }
    };
    tree.end();
    if streaming {
        let _ = tokio::time::timeout(LAST_OUTPUT_WAIT, streams).await;
    }
    Ok(match ended {
        Ok(status) => Ended::Exited(status?),
        Err(_) => Ended::TimedOut,
    })
}

async fn write_all(pipe: Option<ChildStdin>, input: Option<Vec<u8>>) {
    if let (Some(mut pipe), Some(input)) = (pipe, input) {
        let _ = pipe.write_all(&input).await;
    }
}

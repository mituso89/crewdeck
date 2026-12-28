use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, Command};

use crate::kept::read_into;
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
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut tree = ProcessTree::spawn(command)?;
    let pipes = (tree.stdin(), tree.stdout(), tree.stderr());
    let mut stdout = KeptOutput::default();
    let mut stderr = KeptOutput::default();
    let ended = {
        let streams = async {
            tokio::join!(
                write_all(pipes.0, input),
                read_into(&mut stdout, pipes.1, limits.output_bytes),
                read_into(&mut stderr, pipes.2, limits.output_bytes),
            );
        };
        tokio::pin!(streams);
        let mut streaming = true;
        let ended = {
            let exited = tokio::time::timeout(limits.time, tree.exited());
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
        ended
    };
    Ok(Finished {
        ended: match ended {
            Ok(status) => Ended::Exited(status?),
            Err(_) => Ended::TimedOut,
        },
        stdout,
        stderr,
    })
}

async fn write_all(pipe: Option<ChildStdin>, input: Option<Vec<u8>>) {
    if let (Some(mut pipe), Some(input)) = (pipe, input) {
        let _ = pipe.write_all(&input).await;
    }
}

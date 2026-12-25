use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use agent_client_protocol::{
    AcpAgentConfig, Agent, BoxFuture, ByteStreams, Channel, Client, ConnectTo, ConnectionDriver,
    Error,
};
use process_wrap::tokio::{ChildWrapper, CommandWrap, CreationFlags, JobObject, KillOnDrop};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt as _, TokioAsyncWriteCompatExt as _};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXIT_GRACE: Duration = Duration::from_secs(1);
const STDERR_TAIL: usize = 64 * 1024;

type Streams = ByteStreams<Compat<ChildStdin>, Compat<ChildStdout>>;
type Work = BoxFuture<'static, Result<(), Error>>;

pub(crate) struct JobAgent {
    config: AcpAgentConfig,
}

impl JobAgent {
    pub(crate) fn new(config: AcpAgentConfig) -> Self {
        Self { config }
    }

    fn spawn(self) -> io::Result<(Streams, Process)> {
        let mut command = Command::new(self.config.command());
        command
            .args(self.config.arguments())
            .envs(self.config.environment())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = CommandWrap::from(command)
            .wrap(CreationFlags(CREATE_NO_WINDOW))
            .wrap(KillOnDrop)
            .wrap(JobObject)
            .spawn()?;
        let missing = || io::Error::other("the agent has no standard streams");
        let stdin: ChildStdin = child.stdin().take().ok_or_else(missing)?;
        let stdout: ChildStdout = child.stdout().take().ok_or_else(missing)?;
        let stderr: ChildStderr = child.stderr().take().ok_or_else(missing)?;
        Ok((
            ByteStreams::new(stdin.compat_write(), stdout.compat()),
            Process {
                job: child,
                stderr: tokio::spawn(tail(stderr)),
            },
        ))
    }
}

impl ConnectTo<Client> for JobAgent {
    async fn connect_to(self, client: impl ConnectTo<Agent>) -> Result<(), Error> {
        let (streams, process) = self.spawn().map_err(Error::into_internal_error)?;
        process
            .supervise(Box::pin(ConnectTo::<Client>::connect_to(streams, client)))
            .await
    }

    fn into_channel_and_future(self) -> (Channel, Option<ConnectionDriver>) {
        match self.spawn() {
            Ok((streams, process)) => {
                let (channel, driver) = ConnectTo::<Client>::into_channel_and_future(streams);
                let driver = driver.map(|driver| driver.map_future(|work| process.supervise(work)));
                (channel, driver)
            }
            Err(error) => {
                let (channel, peer) = Channel::duplex();
                let driver = ConnectionDriver::new(async move {
                    drop(peer);
                    Err(Error::into_internal_error(error))
                });
                (channel, Some(driver))
            }
        }
    }
}

struct Process {
    job: Box<dyn ChildWrapper>,
    stderr: JoinHandle<Vec<u8>>,
}

impl Process {
    async fn supervise(mut self, mut work: Work) -> Result<(), Error> {
        let finished = tokio::select! {
            result = &mut work => Some(result),
            status = self.job.inner_mut().wait() => {
                self.exited(status).await?;
                None
            }
        };
        match finished {
            Some(result) => {
                drop(work);
                match tokio::time::timeout(EXIT_GRACE, self.job.inner_mut().wait()).await {
                    Ok(status) => self.exited(status).await.and(result),
                    Err(_) => result,
                }
            }
            None => tokio::time::timeout(EXIT_GRACE, work)
                .await
                .unwrap_or(Ok(())),
        }
    }

    async fn exited(&mut self, status: io::Result<ExitStatus>) -> Result<(), Error> {
        let _ = self.job.start_kill();
        let status = status.map_err(Error::into_internal_error)?;
        if status.success() {
            return Ok(());
        }
        let stderr = match tokio::time::timeout(EXIT_GRACE, &mut self.stderr).await {
            Ok(Ok(stderr)) => String::from_utf8_lossy(&stderr).trim().to_owned(),
            Ok(Err(_)) | Err(_) => String::new(),
        };
        let message = if stderr.is_empty() {
            format!("Process exited with {status}")
        } else {
            format!("Process exited with {status}: {stderr}")
        };
        Err(Error::internal_error().data(message))
    }
}

async fn tail(mut stderr: impl AsyncRead + Unpin) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut read = [0; 8 * 1024];
    while let Ok(count) = stderr.read(&mut read).await
        && count > 0
    {
        kept.extend_from_slice(&read[..count]);
        if kept.len() > STDERR_TAIL {
            kept.drain(..kept.len() - STDERR_TAIL);
        }
    }
    kept
}

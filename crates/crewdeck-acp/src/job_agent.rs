use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use agent_client_protocol::{
    AcpAgentConfig, Agent, BoxFuture, ByteStreams, Channel, Client, ConnectTo, ConnectionDriver,
    Error,
};
use crewdeck_process::{Kept, KeptOutput, ProcessTree, read_kept};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt as _, TokioAsyncWriteCompatExt as _};

const EXIT_GRACE: Duration = Duration::from_secs(1);
const STDERR_TAIL: Kept = Kept::End(64 * 1024);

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
        let mut tree = ProcessTree::spawn(command)?;
        let missing = || io::Error::other("the agent has no standard streams");
        let stdin: ChildStdin = tree.stdin().ok_or_else(missing)?;
        let stdout: ChildStdout = tree.stdout().ok_or_else(missing)?;
        let stderr: ChildStderr = tree.stderr().ok_or_else(missing)?;
        Ok((
            ByteStreams::new(stdin.compat_write(), stdout.compat()),
            Process {
                tree,
                stderr: tokio::spawn(read_kept(stderr, STDERR_TAIL)),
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
    tree: ProcessTree,
    stderr: JoinHandle<KeptOutput>,
}

impl Process {
    async fn supervise(mut self, mut work: Work) -> Result<(), Error> {
        let finished = tokio::select! {
            result = &mut work => Some(result),
            status = self.tree.exited() => {
                self.exited(status).await?;
                None
            }
        };
        match finished {
            Some(result) => {
                drop(work);
                match tokio::time::timeout(EXIT_GRACE, self.tree.exited()).await {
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
        self.tree.end();
        let status = status.map_err(Error::into_internal_error)?;
        if status.success() {
            return Ok(());
        }
        let stderr = match tokio::time::timeout(EXIT_GRACE, &mut self.stderr).await {
            Ok(Ok(stderr)) => stderr.text().trim().to_owned(),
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
